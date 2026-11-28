//! The original stage site owns physical products, while each admission owns
//! its current descriptor and pointer receipts. Reopen only changed components.
use super::*;
use nvn::abi as vk;
mod banks;
mod lookup {
    //! Native lookup ownership follows the currently selected original material.
    use super::*;

    #[derive(Default)]
    pub(super) struct Lookup {
        owner: std::sync::Weak<Material>,
        runtime: bool,
        image: (u64, u32),
        uses: nvn::PhysicalInputs,
        checks: Arc<[nvn::NullCheck]>,
        proof: MappingProof,
    }
    impl Lookup {
        pub fn mappings_current(&mut self, device: &Device) -> bool {
            self.proof
                .current(device, self.uses.iter(), &self.checks, &[])
        }
        pub fn bind(
            &mut self,
            input: &PacketInputs<'_>,
            cache: &NativeCache,
            device: &mut Device,
        ) -> Result<((u64, u32), &nvn::PhysicalInputs, &Arc<[nvn::NullCheck]>), BootFault> {
            if self.owner.as_ptr() != Arc::as_ptr(input.material)
                || self.runtime != input.runtime_directory
                || !self.mappings_current(device)
            {
                let proof = MappingProof::capture(device);
                let mut uses = Vec::new();
                let mut checks = Vec::new();
                let image = input.material.lookup(
                    input.runtime_directory,
                    &cache.directories,
                    device,
                    &mut uses,
                    &mut checks,
                )?;
                self.image = image;
                self.uses = uses.into();
                self.proof = proof;
                self.checks = checks.into();
                self.owner = Arc::downgrade(input.material);
                self.runtime = input.runtime_directory;
            }
            Ok((self.image, &self.uses, &self.checks))
        }
    }
}
mod proof {
    //! Reopen only revoked mappings. An insertion can fill a vacancy without
    //! advancing the mapping removal revision.
    use super::*;

    #[derive(Default)]
    pub(super) struct MappingProof {
        cut: (u64, u64),
        checked_revision: u64,
    }

    impl MappingProof {
        pub fn capture(device: &Device) -> Self {
            let cut = device.mapping_cut();
            Self {
                cut,
                checked_revision: cut.0,
            }
        }

        pub fn current<'a>(
            &mut self,
            device: &Device,
            uses: impl Iterator<Item = &'a PhysicalUse>,
            checks: &[nvn::NullCheck],
            holes: &[nvn::MapVacancy],
        ) -> bool {
            self.current_with(device, holes, || {
                uses.into_iter().all(|usage| usage.range.mappings_current())
                    && checks.iter().all(nvn::NullCheck::mappings_current)
            })
        }

        pub fn current_with(
            &mut self,
            device: &Device,
            holes: &[nvn::MapVacancy],
            mappings_current: impl FnOnce() -> bool,
        ) -> bool {
            let cut = device.mapping_cut();
            if self.cut.0 > cut.0 || self.cut.1 > cut.1 {
                return false;
            }
            let revision = device.mapping_revision();
            if (self.checked_revision == revision || mappings_current())
                && holes.iter().all(nvn::MapVacancy::current)
            {
                self.checked_revision = revision;
                true
            } else {
                false
            }
        }
    }
}
mod qualifier {
    //! Bind late byte selection once per consumed bank and affine-directory version.
    use super::*;

    #[derive(Default)]
    pub(super) struct Qualifier {
        selector: std::sync::Weak<qualification::Selector>,
        source: std::sync::Weak<n::Source>,
        spans: std::sync::Weak<std::sync::OnceLock<Arc<[n::MemorySpan]>>>,
        banks: Vec<(usize, Bank, [u64; 3])>,
        driver_patch: Option<(u64, u64)>,
        bound: Option<Arc<dyn nvn::TextureQualifier>>,
    }
    impl Qualifier {
        pub fn bind(
            &mut self,
            selector: Option<&Arc<qualification::Selector>>,
            input: &PacketInputs<'_>,
            constants: &[n::ConstantBank; n::CBUF_COUNT],
            spans: &root_data::Spans,
        ) -> Option<Arc<dyn nvn::TextureQualifier>> {
            let Some(selector) = selector else {
                *self = Self::default();
                return None;
            };
            let constant = |slot: usize| {
                let value = constants[slot];
                [
                    value.address,
                    u64::from(value.bytes),
                    u64::from(value.flags),
                ]
            };
            if self.selector.as_ptr() == Arc::as_ptr(selector)
                && self.source.as_ptr() == Arc::as_ptr(input.source)
                && self.spans.as_ptr() == Arc::as_ptr(spans)
                && self.driver_patch == input.driver_patch
                && self.banks.iter().all(|(slot, bank, physical)| {
                    bank.same_owner(&input.operands.banks.banks[*slot])
                        && *physical == constant(*slot)
                })
            {
                return self.bound.clone();
            }
            let mut mask = selector.bank_mask();
            self.banks.clear();
            while mask != 0 {
                let slot = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                self.banks.push((
                    slot,
                    input.operands.banks.banks[slot].clone(),
                    constant(slot),
                ));
            }
            self.bound = selector.bind(input, constants, spans.clone());
            self.selector = Arc::downgrade(selector);
            self.source = Arc::downgrade(input.source);
            self.spans = Arc::downgrade(spans);
            self.driver_patch = input.driver_patch;
            self.bound.clone()
        }
    }
}
mod windows;
use proof::MappingProof;

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Publication {
    banks: [banks::Binding; n::CBUF_COUNT],
    windows: windows::Windows,
    hints: windows::Hints,
    lookup: lookup::Lookup,
    root: nvn::DataPublication,
    qualifier: qualifier::Qualifier,
    facts: Option<Facts>,
    cached: Option<CachedPacket>,
}
struct CachedPacket {
    source: std::sync::Weak<n::Source>,
    banks: std::sync::Weak<Banks>,
    windows: std::sync::Weak<[roots::Window]>,
    hints: std::sync::Weak<[Option<u64>]>,
    material: std::sync::Weak<Material>,
    words: RootWords,
    driver_patch: Option<(u64, u64)>,
    patch_first_group: bool,
    runtime_directory: bool,
    partial_descriptors: bool,
    mapping_revision: u64,
    packet: Arc<StagePacket>,
}
impl CachedPacket {
    fn matches(&self, input: &PacketInputs<'_>, device: &Device) -> bool {
        if self.mapping_revision != device.mapping_revision()
            || self.words != input.words
            || self.driver_patch != input.driver_patch
            || self.patch_first_group != input.patch_first_group
            || self.runtime_directory != input.runtime_directory
            || self.partial_descriptors != device.caps().partial_descriptors
            || self.source.as_ptr() != Arc::as_ptr(input.source)
            || self.banks.as_ptr() != Arc::as_ptr(&input.operands.banks)
            || !std::ptr::eq(self.windows.as_ptr(), Arc::as_ptr(&input.operands.windows))
            || !std::ptr::eq(self.hints.as_ptr(), Arc::as_ptr(&input.operands.hints))
            || self.material.as_ptr() != Arc::as_ptr(input.material)
            || !Arc::ptr_eq(&self.packet.artifact, input.artifact)
            || !self.packet.layout.same_owner(input.layout)
            || self.packet.graphics_request() != input.graphics_request
            || self.packet.rate_selector != input.rate_selector
            || !std::ptr::eq(
                self.packet.descriptor_witnesses().as_ptr(),
                input.witnesses.as_ptr(),
            )
            || self.packet.descriptor_witnesses().len() != input.witnesses.len()
        {
            return false;
        }
        match (&self.packet.pointers, input.pointer_witness) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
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
        receipt: &Arc<nvn::DormantReceipt>,
    ) -> Option<bool> {
        self.root.nominate_dormant_inputs(owner, receipt)
    }

    pub(in crate::graphics::guest_shaders) fn try_cached(
        &self,
        input: &PacketInputs<'_>,
        device: &Device,
    ) -> Option<Arc<StagePacket>> {
        self.cached
            .as_ref()
            .filter(|cached| cached.matches(input, device))
            .map(|cached| cached.packet.clone())
    }

    pub(in crate::graphics::guest_shaders) fn packet(
        &mut self,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        device: &mut Device,
    ) -> Result<Arc<StagePacket>, BootFault> {
        if let Some(packet) = self.try_cached(input, device) {
            return Ok(packet);
        }
        let same_code = self
            .facts
            .as_ref()
            .is_some_and(|facts| facts.same_code(input, false));
        // Source/artifact compatibility is immutable. Reuse the original
        // template's admitted analysis for both bank footprints and indirect
        // mirrors. Current launch requirements still decide which physical words are needed.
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
            scene.as_ref().map(|scene| *scene).map_err(|_| ()),
            compatible_reads.then_some(input.analysis.as_ref()),
        );
        let physical_driver_patch = input.physical_driver_patch(driver_copy_words);
        let mutable = physical_driver_patch.is_some() || input.patch_first_group;
        if !same_code {
            if self
                .facts
                .as_ref()
                .is_some_and(|facts| !Arc::ptr_eq(&facts.source, input.source))
            {
                // A C1 extent proves no identity across different sources.
                self.banks = std::array::from_fn(|_| banks::Binding::default());
            } else {
                // Source/artifact facts own the fixed-read proof.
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
                diagnostic: false,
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
        let mut groups: [nvn::PhysicalInputs; n::CBUF_COUNT + 4] = Default::default();
        let mut bank_uses = 0;
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut scene_driver_use = None;
        let mut indirect_driver = None;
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
                facts.scene.is_some(),
                facts.prefixes[slot],
                if facts.tagged || facts.origin_reader {
                    None
                } else {
                    facts
                        .read_ranges
                        .as_ref()
                        .and_then(|analysis| analysis.constant_read_ranges[slot].as_ref())
                },
                if facts.tagged {
                    None
                } else {
                    facts.read_ranges.as_ref().map(|a| a.compute_group_reads)
                },
                physical_driver_patch,
            )?;
            constants[slot] = bank.constant;
            if bank.uses.iter().next().is_some() && slot == 0 && facts.scene.is_some() {
                scene_driver_use = Some(bank_uses);
            }
            bank_uses += bank.uses.len();
            groups[slot] = bank.uses;
            holes.extend_from_slice(bank.holes);
            indirect_driver = indirect_driver.or(bank.indirect);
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
        groups[n::CBUF_COUNT + 3] = vec![root_input].into();
        let uses = nvn::PhysicalInputs::join(groups);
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
                scene_driver_use,
                scene_windows,
            )
        });
        let material = scene
            .as_ref()
            .and_then(|scene| scene.pack_overwrites(native.material.as_ref()?))
            .or_else(|| native.material.clone());
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|hole| hole.identity());
        let packet = Arc::new(StagePacket {
            witnesses: input.witnesses.clone(),
            pointers: input.pointer_witness.clone(),
            diagnostic_source: facts.tagged.then(|| Arc::new(input.source.identity())),
            null_checks,
            holes,
            artifact: input.artifact.clone(),
            graphics_request: input.graphics_request,
            rate_selector: input.rate_selector,
            root: address,
            immutable_root,
            uses,
            layout: input.layout.clone(),
            material,
            qualifier,
            indirect_driver,
            driver_copy_words,
            indirect_first_group,
            subgroup32: crate::graphics::guest_shaders::startup::ShaderCaps::from(device.caps())
                .pins_subgroup32(facts.stage, input.artifact.local_size),
            scene,
            scene_origin_reader: facts.origin_reader,
        });
        if !mutable && facts.scene.is_none() && !facts.origin_reader && !facts.tagged {
            self.cached = Some(CachedPacket {
                source: Arc::downgrade(input.source),
                banks: Arc::downgrade(&input.operands.banks),
                windows: Arc::downgrade(&input.operands.windows),
                hints: Arc::downgrade(&input.operands.hints),
                material: Arc::downgrade(input.material),
                words: input.words,
                driver_patch: input.driver_patch,
                patch_first_group: input.patch_first_group,
                runtime_directory: input.runtime_directory,
                partial_descriptors: device.caps().partial_descriptors,
                mapping_revision: device.mapping_revision(),
                packet: packet.clone(),
            });
        } else {
            self.cached = None;
        }
        Ok(packet)
    }
}
