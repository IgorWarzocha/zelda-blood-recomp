//! The original stage site owns physical products, while each admission owns
//! its current descriptor and pointer receipts. Reopen only changed components.
use super::*;
use nvn::abi as vk;
mod banks;
mod identity;
mod lookup;
mod qualifier;
mod windows;
pub(in crate::graphics::guest_shaders) use identity::PacketBuild;
use identity::{Identity, MappingProof};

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
// These products serve only whole-packet lending. Mutable or unretained
// invocations keep their component owners without constructing this snapshot.
struct RetainedPacket {
    packet: Arc<PhysicalPacket>,
    identity: Identity,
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
        let mutable = input.physical_driver_patch().is_some() || input.patch_first_group;
        let reason = if mutable {
            Some(PacketBuild::Mutable)
        } else if let Some(current) = &mut self.current {
            let logical_banks = if diagnostic || current.packet.scene.is_some() {
                u32::MAX
            } else {
                self.qualifier.captured_banks
            };
            let reason = if same_code {
                current
                    .identity
                    .mismatch(
                        input,
                        input.omits_first_instance()
                            && !diagnostic
                            && current.packet.scene.is_none()
                            && !self.qualifier.first_instance_input,
                        &self.facts.as_ref().unwrap().prefixes,
                        logical_banks,
                    )
                    .or_else(|| {
                        (!self
                            .banks
                            .iter_mut()
                            .all(|bank| bank.mappings_current(device))
                            || !self.windows.mappings_current(device)
                            || !self.lookup.mappings_current(device))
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
        if !same_code {
            self.banks = std::array::from_fn(|_| banks::Binding::default());
            self.windows = Default::default();
            self.hints = Default::default();
            self.lookup = Default::default();
            self.qualifier = Default::default();
            let (fault_address, tagged) =
                device.fault_lane(&input.source.identity()).map_err(fault)?;
            self.facts = Some(Facts {
                source: input.source.clone(),
                artifact: input.artifact.clone(),
                diagnostic,
                scene: input.source.scene_postprocess_stage().map_err(fault)?,
                origin_reader: input.artifact.stage == n::Stage::Fragment
                    && input.source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE,
                stage: graphics::stage_flags(input.artifact.stage),
                fault: fault_address,
                tagged,
                prefixes: banks::read_prefixes(&input.artifact.interface.constants),
            });
        }
        let facts = self.facts.as_ref().unwrap();
        let diagnostic_source = diagnostic.then(|| input.source.identity());
        let fade_vertex = diagnostic_source == Some(nvn::scene::FADE_VERTEX);
        let fade_fragment = diagnostic_source == Some(nvn::scene::FADE_FRAGMENT);
        let mut uses = Vec::new();
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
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
            )?;
            constants[slot] = bank.constant;
            if let Some(usage) = bank.usage {
                if fade_fragment
                    && slot == 7
                    && let Bank::Guest(range) = input.banks.banks[slot]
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
            holes.extend_from_slice(bank.holes);
            indirect_driver = indirect_driver.or(bank.indirect);
        }
        let windows = self.windows.bind(input.windows, device)?;
        uses.extend_from_slice(&windows.uses);
        holes.extend_from_slice(&windows.holes);
        let (hint_address, hint_count, hint_use) =
            self.hints.bind(&windows, input.hint_pointers, device)?;
        uses.extend(hint_use);
        let (image, lookup_uses, null_checks) = self.lookup.bind(input, cache, device)?;
        uses.extend_from_slice(lookup_uses);
        let null_checks = null_checks.clone();
        let mut state = roots::state(constants, windows.memory, image, facts.fault, input.words);
        state.hint_address = hint_address;
        state.hint_count = hint_count;
        let root_words = state.words();
        let root = if input.patch_first_group {
            device
                .private_data(&roots::words(root_words))
                .map_err(fault)?
        } else {
            self.root
                .publish_record(device, n::ROOT_WORDS * 4, root_words.iter().copied())
                .map_err(fault)?
        };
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
                input.hint_pointers,
                input.windows
            );
        }
        let indirect_first_group = input
            .patch_first_group
            .then(|| root.slice(83 * 4, 4))
            .transpose()
            .map_err(fault)?;
        let address = root.address();
        uses.push(PhysicalUse {
            range: root,
            write: false,
        });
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
                input.banks,
                state,
                windows.spans.get().unwrap().to_vec(),
            )
        });
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|hole| hole.identity());
        let packet = Arc::new(PhysicalPacket {
            diagnostic_sources: facts.tagged.then(|| Arc::from([input.source.identity()])),
            null_checks,
            holes,
            artifact: input.artifact.clone(),
            graphics_request: input.graphics_request,
            rate_selector: input.rate_selector,
            root: address,
            uses: uses.into(),
            layout: input.layout.clone(),
            materials: native.materials.clone(),
            qualifiers,
            indirect_driver,
            indirect_first_group,
            subgroup32: device.caps().subgroup32_stages.contains(facts.stage),
            scene,
            scene_origin_reader: facts.origin_reader,
            fade_operand: fade_operand.map(Box::new),
        });
        if !mutable
            && self.root.retained()
            && self.banks.iter().all(banks::Binding::retained)
            && self.windows.retained()
            && self.hints.retained()
        {
            self.current = Some(RetainedPacket {
                identity: Identity::capture(input),
                packet: packet.clone(),
            });
        }
        Ok((StagePacket::admitted(packet, input), reason))
    }
}
