//! The original stage site owns physical products, while each admission owns
//! its current descriptor and pointer receipts. Reopen only changed components.
use super::*;
use nvn::abi as vk;
mod banks;
mod lookup;
mod proof;
mod qualifier;
mod windows;
use proof::MappingProof;
use std::sync::Weak;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(in crate::graphics::guest_shaders) enum PacketBuild {
    Empty,
    Mutable,
    Unretained,
    Code,
    Layout,
    Material,
    Roots,
    Driver,
    Banks,
    Windows,
    Hints,
    Mapping,
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Publication {
    current: Option<RetainedPacket>,
    banks: [banks::Binding; n::CBUF_COUNT],
    windows: windows::Windows,
    hints: windows::Hints,
    lookup: lookup::Lookup,
    root: nvn::DataPublication,
    qualifier: qualifier::Qualifier,
    facts: Option<Facts>,
}
// Lend the assembled output only while its original producers still match.
// No bank bytes, directory rows or mapping witnesses are copied into a key.
struct RetainedPacket {
    packet: Arc<PhysicalPacket>,
    operands: Operands,
    material: Weak<Material>,
    words: stages::RootWords,
    runtime: bool,
    driver_patch: Option<(u64, u64)>,
    proof: MappingProof,
}
impl RetainedPacket {
    fn changed(&self, input: &PacketInputs<'_>) -> Option<PacketBuild> {
        use PacketBuild::*;
        if !self.packet.layout.same_owner(input.layout) || self.runtime != input.runtime_directory {
            return Some(Layout);
        }
        if self.material.as_ptr() != Arc::as_ptr(input.material) {
            return Some(Material);
        }
        if self.words != input.words {
            return Some(Roots);
        }
        if self.driver_patch != input.driver_patch {
            return Some(Driver);
        }
        if !Arc::ptr_eq(&self.operands.banks, &input.operands.banks) {
            return Some(Banks);
        }
        if !Arc::ptr_eq(&self.operands.windows, &input.operands.windows) {
            return Some(Windows);
        }
        if !Arc::ptr_eq(&self.operands.hints, &input.operands.hints) {
            return Some(Hints);
        }
        None
    }
}
struct Facts {
    source: Arc<n::Source>,
    artifact: Arc<n::Artifact>,
    diagnostic: bool,
    scene: Option<n::ScenePostprocessStage>,
    origin_reader: bool,
    stage: vk::ShaderStageFlags,
    fault: u64,
    tagged: bool,
    prefixes: [usize; n::CBUF_COUNT],
    read_ranges: Option<Arc<n::Analysis>>,
}
impl Facts {
    fn same_code(&self, input: &PacketInputs<'_>, diagnostic: bool) -> bool {
        self.diagnostic == diagnostic
            && Arc::ptr_eq(&self.source, input.source)
            && Arc::ptr_eq(&self.artifact, input.artifact)
    }
}
impl Publication {
    pub(in crate::graphics::guest_shaders) fn nominate_dormant_inputs(
        &self,
        owner: &Arc<dyn nvn::DormantInputs>,
    ) -> bool {
        self.root.nominate_dormant_inputs(owner)
    }

    pub(in crate::graphics::guest_shaders) fn packet(
        &mut self,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        device: &mut Device,
    ) -> Result<(Arc<StagePacket>, Option<PacketBuild>), BootFault> {
        let diagnostic = device.scene_window_trace_enabled();
        let same_code = self
            .facts
            .as_ref()
            .is_some_and(|facts| facts.same_code(input, diagnostic));
        // Source/artifact compatibility is immutable. Reuse the original
        // template's admitted analysis for both bank footprints and indirect
        // mirrors, including on packet hits. Current launch and diagnostic
        // requirements still decide which physical words are needed.
        let compatible_reads = if same_code {
            self.facts.as_ref().unwrap().read_ranges.is_some()
        } else {
            input.analysis.native_constants == input.artifact.interface.constants
        };
        let scene = if same_code {
            Ok(self.facts.as_ref().unwrap().scene)
        } else {
            input.source.scene_postprocess_stage()
        };
        let driver_copy_words = input.driver_copy_words(
            diagnostic,
            scene.as_ref().map(|scene| *scene).map_err(|_| ()),
            compatible_reads.then_some(input.analysis.as_ref()),
        );
        let physical_driver_patch = input.physical_driver_patch(driver_copy_words);
        let mutable = physical_driver_patch.is_some() || input.patch_first_group;
        let reason = if mutable {
            Some(PacketBuild::Mutable)
        } else if let Some(current) = &mut self.current {
            let reason = if same_code {
                current.changed(input).or_else(|| {
                    (!current.proof.current(
                        device,
                        current.packet.uses.iter(),
                        &current.packet.null_checks,
                        &current.packet.holes,
                    ))
                    .then_some(PacketBuild::Mapping)
                })
            } else {
                Some(PacketBuild::Code)
            };
            if reason.is_none() {
                if !device.owns_physical(&current.packet.uses.last().unwrap().range) {
                    return Err(fault(nvn::Error::WrongDevice));
                }
                return Ok((StagePacket::admitted(current.packet.clone(), input), None));
            }
            reason
        } else {
            Some(if self.facts.is_none() {
                PacketBuild::Empty
            } else {
                PacketBuild::Unretained
            })
        };
        // Return this optional use before publishing changed bytes. Actual
        // recorded consumers still hold their original Buffer leases.
        self.current = None;
        let proof = MappingProof::capture(device);
        if !same_code {
            if self
                .facts
                .as_ref()
                .is_some_and(|facts| !Arc::ptr_eq(&facts.source, input.source))
            {
                // A C1 extent proves no identity across different sources.
                self.banks = std::array::from_fn(|_| banks::Binding::default());
            }
            let (fault_address, tagged) =
                device.fault_lane(&input.source.identity()).map_err(fault)?;
            self.facts = Some(Facts {
                source: input.source.clone(),
                artifact: input.artifact.clone(),
                diagnostic,
                scene: scene.map_err(fault)?,
                origin_reader: input.artifact.stage == n::Stage::Fragment
                    && input.source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE,
                stage: graphics::stage_flags(input.artifact.stage),
                fault: fault_address,
                tagged,
                prefixes: banks::read_prefixes(&input.artifact.interface.constants),
                read_ranges: compatible_reads.then(|| input.analysis.clone()),
            });
        }
        let facts = self.facts.as_ref().unwrap();
        let snapshot =
            input.artifact.stage == n::Stage::Compute && input.dispatch_snapshot_configured();
        let diagnostic_source = diagnostic.then(|| input.source.identity());
        let fade_vertex = diagnostic_source == Some(nvn::scene::FADE_VERTEX);
        let fade_fragment = diagnostic_source == Some(nvn::scene::FADE_FRAGMENT);
        let mut uses = Vec::new();
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut scene_driver_use = None;
        let mut indirect_driver = None;
        let mut fade_operand = None;
        let mut active = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            active &= active - 1;
            let bank = self.banks[slot].bind(
                slot,
                input,
                cache,
                device,
                facts.scene.is_some() || fade_vertex || (fade_fragment && slot == 7),
                facts.prefixes[slot],
                if facts.diagnostic || facts.tagged || facts.origin_reader || snapshot {
                    None
                } else {
                    facts
                        .read_ranges
                        .as_ref()
                        .and_then(|analysis| analysis.constant_read_ranges[slot].as_ref())
                },
                if facts.diagnostic || facts.tagged || snapshot {
                    None
                } else {
                    facts.read_ranges.as_ref().map(|a| a.compute_group_reads)
                },
                physical_driver_patch,
            )?;
            constants[slot] = bank.constant;
            if let Some(usage) = bank.usage {
                if slot == 0 && facts.scene.is_some() {
                    scene_driver_use = Some(uses.len());
                }
                if fade_fragment
                    && slot == 7
                    && let Bank::Guest(range) = input.operands.banks.banks[slot]
                {
                    fade_operand =
                        usage
                            .range
                            .slice(0, 44)
                            .ok()
                            .map(|data| nvn::scene::FadeOperand {
                                guest: range.address,
                                data,
                            });
                }
                uses.push(usage);
            }
            uses.extend_from_slice(bank.additional);
            holes.extend_from_slice(bank.holes);
            indirect_driver = indirect_driver.or(bank.indirect);
        }
        let windows = self.windows.bind(
            &input.operands.windows,
            device,
            input.artifact.stage != n::Stage::Compute,
        )?;
        windows.trace_admission(input.source);
        let window_start = uses.len();
        let banks: nvn::PhysicalInputs = std::mem::take(&mut uses).into();
        holes.extend_from_slice(&windows.holes);
        let (hint_address, hint_count, hint_use) =
            self.hints.bind(&windows, &input.operands.hints, device)?;
        uses.extend(hint_use);
        let scene_windows = window_start..window_start + windows.uses.len() + uses.len();
        let (image, lookup_uses, null_checks) = self.lookup.bind(input, cache, device)?;
        let uses = nvn::PhysicalInputs::join([
            banks,
            windows.uses.clone(),
            uses.into(),
            lookup_uses.clone(),
        ]);
        let null_checks = null_checks.clone();
        let mut state = roots::state(constants, windows.memory, image, facts.fault, input.words);
        state.hint_address = hint_address;
        state.hint_count = hint_count;
        let root_words = state.words();
        let (root, immutable_root) = if input.patch_first_group {
            (
                device
                    .draw_operand_data(&roots::words(root_words))
                    .map_err(fault)?,
                None,
            )
        } else if input.graphics_request.is_some()
            && !mutable
            && facts.scene.is_none()
            && !facts.origin_reader
            && !fade_vertex
            && !fade_fragment
            && !facts.tagged
        {
            self.root.publish_root(device, root_words).map_err(fault)?
        } else {
            (
                self.root
                    .publish_rows(device, std::slice::from_ref(&root_words), |words| *words)
                    .map_err(fault)?,
                None,
            )
        };
        if fade_vertex {
            fade_operand = fade::vertex(input, windows.spans.get().unwrap(), uses.as_slice());
        }
        if facts.tagged {
            let ranges: Vec<_> = windows
                .spans
                .get()
                .unwrap()
                .iter()
                .map(|span| (span.guest, span.bytes, span.access))
                .collect();
            eprintln!(
                "nvn.fault_packet source={} roots={:x?} requested={:x?} resident={ranges:x?}",
                super::super::startup::hex(input.source.identity()),
                input.operands.hints,
                input.operands.windows
            );
        }
        let indirect_first_group = input
            .patch_first_group
            .then(|| root.slice(83 * 4, 4))
            .transpose()
            .map_err(fault)?;
        let address = root.address();
        let root_input = PhysicalUse {
            range: root,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        };
        let uses = nvn::PhysicalInputs::join([uses, vec![root_input].into()]);
        let defer = input.runtime_directory
            && device.caps().partial_descriptors
            && !facts.origin_reader
            && facts.scene.is_none();
        let native = input.material.native(cache, device, defer)?;
        let qualifiers =
            self.qualifier
                .bind(native.selector.as_ref(), input, &constants, &windows.spans);
        let scene = facts.scene.map(|stage| {
            scene::Original::retain(
                stage,
                &input.operands.banks,
                state,
                scene_driver_use,
                scene_windows,
            )
        });
        let materials = scene
            .as_ref()
            .and_then(|scene| scene.pack_overwrites(&native.materials))
            .unwrap_or_else(|| native.materials.clone());
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|hole| hole.identity());
        let packet = Arc::new(PhysicalPacket {
            diagnostic_sources: (facts.tagged || crate::graphics::guest_memory::lineage::enabled())
                .then(|| Arc::from([input.source.identity()])),
            null_checks,
            holes,
            artifact: input.artifact.clone(),
            graphics_request: input.graphics_request,
            rate_selector: input.rate_selector,
            root: address,
            immutable_root,
            uses,
            layout: input.layout.clone(),
            materials,
            qualifiers,
            indirect_driver,
            driver_copy_words,
            indirect_first_group,
            subgroup32: crate::graphics::guest_shaders::startup::ShaderCaps::from(device.caps())
                .pins_subgroup32(facts.stage, input.artifact.local_size),
            scene,
            scene_origin_reader: facts.origin_reader,
            fade_operand: fade_operand.map(Box::new),
            world_c3: (constants[3].address, constants[3].bytes),
        });
        if !mutable
            && self.root.retained()
            && self.banks.iter().all(banks::Binding::retained)
            && self.windows.retained()
            && self.hints.retained()
        {
            self.current = Some(RetainedPacket {
                packet: packet.clone(),
                operands: input.operands.clone(),
                material: Arc::downgrade(input.material),
                words: input.words,
                runtime: input.runtime_directory,
                driver_patch: input.driver_patch,
                proof,
            });
        }
        Ok((StagePacket::admitted(packet, input), reason))
    }
}
