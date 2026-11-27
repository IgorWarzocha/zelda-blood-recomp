//! The original stage site owns physical products, while each admission owns
//! its current descriptor and pointer receipts. Reopen only changed components.
use super::*;
use nvn::abi as vk;
mod banks;
mod lookup;
mod operands;
mod proof;
mod qualifier;
mod windows;
use proof::MappingProof;

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Publication {
    banks: [banks::Binding; n::CBUF_COUNT],
    windows: windows::Windows,
    hints: windows::Hints,
    lookup: lookup::Lookup,
    root: operands::ImagePublication,
    qualifier: qualifier::Qualifier,
    facts: Option<Facts>,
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
    ) -> Result<Arc<StagePacket>, BootFault> {
        let diagnostic = device.scene_window_trace_enabled();
        let same_code = self
            .facts
            .as_ref()
            .is_some_and(|facts| facts.same_code(input, diagnostic));
        // Source/artifact compatibility is immutable. Reuse the original
        // template's admitted analysis for both bank footprints and indirect
        // mirrors. Current launch and diagnostic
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
        let physical_driver_patch = input
            .physical_driver_patch(driver_copy_words)
            .filter(|_| matches!(input.operands.banks.banks[0], Bank::Registers(_)));
        if !same_code {
            if self
                .facts
                .as_ref()
                .is_some_and(|facts| !Arc::ptr_eq(&facts.source, input.source))
            {
                // A C1 extent proves no identity across different sources.
                self.banks = std::array::from_fn(|_| banks::Binding::default());
            } else {
                // Source/artifact/diagnostic facts own the fixed-read proof.
                // Revoke its bank projections once at this actual mutation.
                self.banks
                    .iter_mut()
                    .for_each(banks::Binding::invalidate_reads);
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
        let mut groups: [nvn::PhysicalInputs; n::CBUF_COUNT + 3] = Default::default();
        let mut bank_uses = 0;
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut fade_operand = None;
        let mut active = input.bank_slots;
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            active &= active - 1;
            if let Bank::Registers(operand) = &input.operands.banks.banks[slot] {
                constants[slot] = constant(0, operand.len() as u64)?;
                if !(slot == 0
                    && physical_driver_patch.is_some()
                    && input.artifact.stage != n::Stage::Compute)
                {
                    constants[slot].flags |= n::CBUF_IMMUTABLE;
                }
                continue;
            }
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
            )?;
            constants[slot] = bank.constant;
            if let Some(usage) = bank.uses.iter().next() {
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
            }
            bank_uses += bank.uses.len();
            groups[slot] = bank.uses;
            holes.extend_from_slice(bank.holes);
        }
        let windows = self.windows.bind(
            &input.operands.windows,
            device,
            input.artifact.stage != n::Stage::Compute,
        )?;
        windows.trace_admission(input.source);
        let window_start = bank_uses;
        holes.extend_from_slice(&windows.holes);
        let (hint_address, hint_count, hint_use) =
            self.hints.bind(&windows, &input.operands.hints, device)?;
        let scene_windows = window_start..window_start + windows.uses.len() + hint_use.len();
        let (image, lookup_uses, null_checks) = self.lookup.bind(input, cache, device)?;
        groups[n::CBUF_COUNT] = windows.uses.clone();
        groups[n::CBUF_COUNT + 1] = hint_use;
        groups[n::CBUF_COUNT + 2] = lookup_uses.clone();
        let uses = nvn::PhysicalInputs::join(groups);
        let null_checks = null_checks.clone();
        let mut state = roots::state(constants, windows.memory, image, facts.fault, input.words);
        state.hint_address = hint_address;
        state.hint_count = hint_count;
        let (root_image, mirror) =
            self.root
                .image(device, input, &state, physical_driver_patch, snapshot)?;
        if fade_vertex {
            fade_operand = fade::vertex(input, windows.spans.get().unwrap(), &uses);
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
        let physical = physical_driver_patch.is_some() || input.patch_first_group;
        let inspect = facts.diagnostic
            || facts.tagged
            || facts.scene.is_some()
            || facts.origin_reader
            || fade_vertex
            || fade_fragment
            || snapshot;
        let mode = if physical {
            Some(if input.artifact.stage == n::Stage::Compute {
                nvn::OperandPlacement::ComputePatch
            } else {
                nvn::OperandPlacement::DrawPatch
            })
        } else if inspect {
            Some(nvn::OperandPlacement::Immutable)
        } else {
            None
        };
        let placed = mode
            .map(|mode| root_image.place(mode))
            .transpose()
            .map_err(fault)?;
        let indirect_driver = physical_driver_patch
            .map(|(byte, size)| {
                let offset = operands::patch_location(input, mirror, byte as usize, size as usize)
                    .ok_or_else(|| fault("driver patch outside compiled stage operands"))?;
                placed
                    .as_ref()
                    .unwrap()
                    .slice(offset as u64, size)
                    .map_err(fault)
            })
            .transpose()?;
        let snapshot_driver = if let (Some(first), Some(target), Some((4, 12))) =
            (mirror, placed.as_ref(), physical_driver_patch)
        {
            let offset = first as u64 + 4;
            let mirror = target.slice(offset, 12).map_err(fault)?;
            indirect_driver
                .as_ref()
                .filter(|d| d.address() != mirror.address())
                .map(|_| mirror)
        } else {
            None
        };
        let indirect_first_group = input
            .patch_first_group
            .then(|| placed.as_ref().unwrap().slice(83 * 4, 4))
            .transpose()
            .map_err(fault)?;
        let (root, uses) = if let Some(slice) = placed {
            let root_input = PhysicalUse {
                range: slice.clone(),
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            };
            (
                nvn::StageRoot::Physical(slice),
                nvn::PhysicalInputs::join([uses, vec![root_input].into()]),
            )
        } else {
            (nvn::StageRoot::Image(root_image.clone()), uses)
        };
        let defer = input.runtime_directory
            && device.caps().partial_descriptors
            && !facts.origin_reader
            && facts.scene.is_none();
        let native = input.material.native(cache, device, defer)?;
        let qualifier =
            self.qualifier
                .bind(native.selector.as_ref(), input, &constants, &windows.spans);
        let scene = facts.scene.map(|stage| {
            scene::Original::retain(
                stage,
                &input.operands.banks,
                state,
                root_image.clone(),
                input.analysis.clone(),
                scene_windows,
            )
        });
        let material = scene
            .as_ref()
            .and_then(|scene| scene.pack_overwrites(native.material.as_ref()?))
            .or_else(|| native.material.clone());
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|hole| hole.identity());
        Ok(Arc::new(StagePacket {
            witnesses: input.witnesses.clone(),
            pointers: input.pointer_witness.clone(),
            diagnostic_source: (facts.tagged || crate::graphics::guest_memory::lineage::enabled())
                .then(|| Arc::new(input.source.identity())),
            null_checks,
            holes,
            artifact: input.artifact.clone(),
            graphics_request: input.graphics_request,
            rate_selector: input.rate_selector,
            root,
            uses,
            layout: input.layout.clone(),
            material,
            qualifier,
            indirect_driver,
            snapshot_driver,
            driver_copy_words,
            indirect_first_group,
            subgroup32: crate::graphics::guest_shaders::startup::ShaderCaps::from(device.caps())
                .pins_subgroup32(facts.stage, input.artifact.local_size),
            scene,
            scene_origin_reader: facts.origin_reader,
            fade_operand: fade_operand.map(Box::new),
            world_c3: (constants[3].address, constants[3].bytes),
        }))
    }
}
