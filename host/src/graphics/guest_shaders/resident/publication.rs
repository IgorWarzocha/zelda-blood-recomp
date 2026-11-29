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
    //! Bind late byte selection once per consumed bank and device page table.
    use super::*;

    #[derive(Default)]
    pub(super) struct Qualifier {
        selector: std::sync::Weak<qualification::Selector>,
        source: std::sync::Weak<n::Source>,
        page_table: std::sync::Weak<nvn::PageTable>,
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
            page_table: &Arc<nvn::PageTable>,
        ) -> Option<Arc<dyn nvn::TextureQualifier>> {
            let Some(selector) = selector else {
                *self = Self::default();
                return None;
            };
            let constant = |slot: usize| {
                let value = constants[slot];
                let address = if matches!(input.operands.banks.banks[slot], Bank::Guest(_)) {
                    value.address
                } else {
                    0
                };
                [address, u64::from(value.bytes), u64::from(value.flags)]
            };
            if self.selector.as_ptr() == Arc::as_ptr(selector)
                && self.source.as_ptr() == Arc::as_ptr(input.source)
                && self.page_table.as_ptr() == Arc::as_ptr(page_table)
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
            self.bound = selector.bind(input, constants, page_table.clone());
            self.selector = Arc::downgrade(selector);
            self.source = Arc::downgrade(input.source);
            self.page_table = Arc::downgrade(page_table);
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
    lookup: lookup::Lookup,
    root: nvn::DataPublication,
    qualifier: qualifier::Qualifier,
    facts: Option<Facts>,
    cached: Option<CachedPacket>,
}
#[derive(Clone, Copy)]
enum CachedBank {
    Ignored,
    Private,
    IgnoredBytes,
    Empty,
    EmptyBytes,
    Source { offset: usize, len: usize },
    Guest(Range),
}
impl CachedBank {
    #[inline]
    fn matches(self, bank: &Bank) -> bool {
        match (self, bank) {
            (Self::Ignored, _) => true,
            (Self::Private, Bank::Bytes(b)) => b.len() > 0,
            (Self::IgnoredBytes, Bank::Bytes(_)) => true,
            (Self::Empty, Bank::Empty) => true,
            (Self::EmptyBytes, Bank::Bytes(b)) => b.len() == 0,
            (Self::Source { offset, len }, Bank::Source { offset: o, len: l }) => {
                offset == *o && len == *l
            }
            (Self::Guest(range), Bank::Guest(other)) => range == *other,
            _ => false,
        }
    }
}

/// Slab-free cached packet template: retains ZERO ReBAR slab `Arc<Buffer>`
/// references across frames, materializing fresh transient slices on hit.
struct CachedPacket {
    source: std::sync::Weak<n::Source>,
    active_slots: u32,
    banks: [CachedBank; n::CBUF_COUNT],
    windows: Arc<[roots::Window]>,
    material: std::sync::Weak<Material>,
    words: RootWords,
    driver_patch: Option<(u64, u64)>,
    patch_first_group: bool,
    runtime_directory: bool,
    partial_descriptors: bool,
    mapping_revision: u64,
    witnesses: Arc<[DescriptorWitness]>,
    null_checks: Arc<[nvn::NullCheck]>,
    holes: Vec<nvn::MapVacancy>,
    artifact: Arc<n::Artifact>,
    graphics_request: Option<[u8; 32]>,
    rate_selector: nvn::graphics::rate_palette::Selector,
    layout: nvn::DescriptorLayout,
    material_native: Option<DescriptorMaterial>,
    selector: Option<Arc<qualification::Selector>>,
    qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
    qualifier_recheck: bool,
    subgroup32: bool,
    base_state: n::RootState,
    static_uses: nvn::PhysicalInputs,
    private_banks: Vec<banks::PrivateSpec>,
    emit_immutable_root: bool,
}
impl CachedPacket {
    fn matches(&self, input: &PacketInputs<'_>, device: &Device) -> bool {
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        self.mapping_revision == device.mapping_revision()
            && self.active_slots == active_slots
            && self.words == input.words
            && self.driver_patch == input.driver_patch
            && self.patch_first_group == input.patch_first_group
            && self.runtime_directory == input.runtime_directory
            && self.partial_descriptors == device.caps().partial_descriptors
            && self.source.as_ptr() == Arc::as_ptr(input.source)
            && self.material.as_ptr() == Arc::as_ptr(input.material)
            && Arc::ptr_eq(&self.artifact, input.artifact)
            && self.layout.same_owner(input.layout)
            && self.graphics_request == input.graphics_request
            && self.rate_selector == input.rate_selector
            && Arc::ptr_eq(&self.witnesses, input.witnesses)
            && (self.holes.is_empty() || self.holes.iter().all(nvn::MapVacancy::current))
            && self
                .banks
                .iter()
                .zip(input.operands.banks.banks.iter())
                .all(|(cached, current)| cached.matches(current))
            && (Arc::ptr_eq(&self.windows, &input.operands.windows)
                || self.windows.as_ref() == input.operands.windows.as_ref())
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
    pub(in crate::graphics::guest_shaders) fn try_cached(
        &mut self,
        input: &PacketInputs<'_>,
        device: &Device,
    ) -> Option<Arc<StagePacket>> {
        let Self {
            cached,
            root,
            qualifier,
            ..
        } = self;
        let cached = cached.as_ref().filter(|c| c.matches(input, device))?;
        let mut state = cached.base_state.clone();
        let extra_uses = if cached.private_banks.is_empty() {
            let root_words = state.words();
            let (root_slice, immutable_root) = if cached.emit_immutable_root {
                root.publish_root(device, root_words).ok()?
            } else {
                (
                    root.publish_rows(device, std::slice::from_ref(&root_words), |w| *w)
                        .ok()?,
                    None,
                )
            };
            let address = root_slice.address();
            let root_use = nvn::PhysicalInputs::single(PhysicalUse {
                range: root_slice,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            });
            let bound_qualifier = if cached.qualifier_recheck {
                qualifier.bind(
                    cached.selector.as_ref(),
                    input,
                    &state.constants,
                    device.page_table(),
                )
            } else {
                cached.qualifier.clone()
            };
            let uses = nvn::PhysicalInputs::join([cached.static_uses.clone(), root_use]);
            return Some(Arc::new(StagePacket {
                witnesses: cached.witnesses.clone(),
                diagnostic_source: None,
                null_checks: cached.null_checks.clone(),
                holes: cached.holes.clone(),
                artifact: cached.artifact.clone(),
                graphics_request: cached.graphics_request,
                rate_selector: cached.rate_selector,
                root: address,
                immutable_root,
                uses,
                layout: cached.layout.clone(),
                material: cached.material_native.clone(),
                qualifier: bound_qualifier,
                indirect_driver: None,
                driver_copy_words: 0,
                indirect_first_group: None,
                subgroup32: cached.subgroup32,
                scene: None,
                scene_origin_reader: false,
            }));
        } else {
            let mut extra = Vec::with_capacity(cached.private_banks.len() + 1);
            let mut scratch = nvn::DataPublication::default();
            for spec in &cached.private_banks {
                let slot = spec.slot as usize;
                let Bank::Bytes(bytes) = &input.operands.banks.banks[slot] else {
                    return None;
                };
                if bytes.len() == 0 {
                    return None;
                }
                let prefix = spec.native_prefix.min(bytes.len()).next_multiple_of(4);
                let slice = bytes
                    .publish(
                        &mut scratch,
                        device,
                        prefix,
                        spec.fixed.as_ref(),
                        spec.ignored,
                    )
                    .ok()?;
                state.constants[slot] =
                    banks::immutable_constant(slice.address(), slice.size()).ok()?;
                extra.push(PhysicalUse {
                    range: slice,
                    write: false,
                    read_role: nvn::PhysicalReadRole::Uniform,
                });
            }
            extra
        };
        let root_words = state.words();
        let (root_slice, immutable_root) = if cached.emit_immutable_root {
            root.publish_root(device, root_words).ok()?
        } else {
            (
                root.publish_rows(device, std::slice::from_ref(&root_words), |w| *w)
                    .ok()?,
                None,
            )
        };
        let address = root_slice.address();
        let mut extra = extra_uses;
        extra.push(PhysicalUse {
            range: root_slice,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        });
        let bound_qualifier = if cached.qualifier_recheck {
            qualifier.bind(
                cached.selector.as_ref(),
                input,
                &state.constants,
                device.page_table(),
            )
        } else {
            cached.qualifier.clone()
        };
        let uses = nvn::PhysicalInputs::join([cached.static_uses.clone(), extra.into()]);
        Some(Arc::new(StagePacket {
            witnesses: cached.witnesses.clone(),
            diagnostic_source: None,
            null_checks: cached.null_checks.clone(),
            holes: cached.holes.clone(),
            artifact: cached.artifact.clone(),
            graphics_request: cached.graphics_request,
            rate_selector: cached.rate_selector,
            root: address,
            immutable_root,
            uses,
            layout: cached.layout.clone(),
            material: cached.material_native.clone(),
            qualifier: bound_qualifier,
            indirect_driver: None,
            driver_copy_words: 0,
            indirect_first_group: None,
            subgroup32: cached.subgroup32,
            scene: None,
            scene_origin_reader: false,
        }))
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
        let can_cache = !mutable && facts.scene.is_none() && !facts.origin_reader && !facts.tagged;
        let mut groups: [nvn::PhysicalInputs; n::CBUF_COUNT + 3] = Default::default();
        let mut bank_uses = 0;
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut scene_driver_use = None;
        let mut indirect_driver = None;
        let mut private_banks = Vec::new();
        let mut private_mask = 0u32;
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let mut cached_banks = [CachedBank::Ignored; n::CBUF_COUNT];
        let mut active = active_slots;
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
            if let Some(spec) = bank.private_spec {
                private_mask |= 1 << slot;
                if can_cache {
                    private_banks.push(spec);
                    cached_banks[slot] = CachedBank::Private;
                }
            } else if can_cache {
                cached_banks[slot] = match &input.operands.banks.banks[slot] {
                    Bank::Empty => CachedBank::Empty,
                    Bank::Guest(range) => CachedBank::Guest(*range),
                    Bank::Source { offset, len } => CachedBank::Source {
                        offset: *offset,
                        len: *len,
                    },
                    Bank::Bytes(_) if facts.prefixes[slot] == 0 => CachedBank::IgnoredBytes,
                    Bank::Bytes(_) => CachedBank::EmptyBytes,
                };
            }
            bank_uses += bank.uses.len();
            groups[slot] = bank.uses;
            holes.extend_from_slice(bank.holes);
            indirect_driver = indirect_driver.or(bank.indirect);
        }
        let windows = self.windows.bind(&input.operands.windows, device)?;
        let window_start = bank_uses;
        holes.extend_from_slice(&windows.holes);
        let scene_windows = window_start..window_start + windows.uses.len();
        let (image, lookup_uses, null_checks) = self.lookup.bind(input, cache, device)?;
        groups[n::CBUF_COUNT] = windows.uses.clone();
        groups[n::CBUF_COUNT + 1] = lookup_uses.clone();
        let null_checks = null_checks.clone();
        let memory = (device.page_table_bda(), device.page_table_l1_entries());
        let state = roots::state(constants, memory, image, facts.fault, input.words);
        let root_words = state.words();
        let emit_immutable_root = input.graphics_request.is_some() && can_cache;
        let (root, immutable_root) = if input.patch_first_group {
            (
                device
                    .draw_operand_data(&roots::words(root_words))
                    .map_err(fault)?,
                None,
            )
        } else if emit_immutable_root {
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
            eprintln!(
                "nvn.fault_packet source={} page_table={:#x} l1={} declared={:x?}",
                super::super::startup::hex(input.source.identity()),
                memory.0,
                memory.1,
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
        groups[n::CBUF_COUNT + 2] = nvn::PhysicalInputs::single(root_input);
        let static_uses = can_cache.then(|| {
            // Join ONLY non-slab physical uses (Guest/Source banks, declared
            // buffer owners, and lookup). Transient ReBAR slices are excluded so
            // CachedPacket NEVER pins a 256 KiB slab across frames.
            let non_slab = (0..n::CBUF_COUNT)
                .filter(|&slot| private_mask & (1 << slot) == 0)
                .map(|slot| groups[slot].clone())
                .chain([windows.uses.clone(), lookup_uses.clone()]);
            nvn::PhysicalInputs::join(non_slab)
        });
        let uses = nvn::PhysicalInputs::join(groups);
        let defer = input.runtime_directory
            && device.caps().partial_descriptors
            && !facts.origin_reader
            && facts.scene.is_none();
        let native = input.material.native(cache, device, defer)?;
        let qualifier = self.qualifier.bind(
            native.selector.as_ref(),
            input,
            &constants,
            device.page_table(),
        );
        let scene = facts.scene.map(|stage| {
            scene::Original::retain(
                stage,
                &input.operands.banks,
                state.clone(),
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
        let subgroup32 = crate::graphics::guest_shaders::startup::ShaderCaps::from(device.caps())
            .pins_subgroup32(facts.stage, input.artifact.local_size);
        let qualifier_recheck = can_cache
            && native.selector.as_ref().is_some_and(|selector| {
                let mut mask = selector.bank_mask();
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    if !matches!(
                        cached_banks[slot],
                        CachedBank::Empty | CachedBank::Source { .. } | CachedBank::Guest(_)
                    ) {
                        return true;
                    }
                }
                false
            });
        if let Some(static_uses) = static_uses {
            let mapping_revision = device.mapping_revision();
            let partial_descriptors = device.caps().partial_descriptors;
            if let Some(cached) = &mut self.cached {
                if cached.source.as_ptr() != Arc::as_ptr(input.source) {
                    cached.source = Arc::downgrade(input.source);
                }
                cached.active_slots = active_slots;
                cached.banks = cached_banks;
                if !Arc::ptr_eq(&cached.windows, &input.operands.windows) {
                    cached.windows = input.operands.windows.clone();
                }
                if cached.material.as_ptr() != Arc::as_ptr(input.material) {
                    cached.material = Arc::downgrade(input.material);
                }
                cached.words = input.words;
                cached.driver_patch = input.driver_patch;
                cached.patch_first_group = input.patch_first_group;
                cached.runtime_directory = input.runtime_directory;
                cached.partial_descriptors = partial_descriptors;
                cached.mapping_revision = mapping_revision;
                if !Arc::ptr_eq(&cached.witnesses, input.witnesses) {
                    cached.witnesses = input.witnesses.clone();
                }
                if !Arc::ptr_eq(&cached.null_checks, &null_checks) {
                    cached.null_checks = null_checks.clone();
                }
                cached.holes.clear();
                cached.holes.extend_from_slice(&holes);
                if !Arc::ptr_eq(&cached.artifact, input.artifact) {
                    cached.artifact = input.artifact.clone();
                }
                cached.graphics_request = input.graphics_request;
                cached.rate_selector = input.rate_selector;
                if !cached.layout.same_owner(input.layout) {
                    cached.layout = input.layout.clone();
                }
                let same_material = match (&cached.material_native, &material) {
                    (Some(a), Some(b)) => a.identity() == b.identity(),
                    (None, None) => true,
                    _ => false,
                };
                if !same_material {
                    cached.material_native = material.clone();
                }
                let same_selector = match (&cached.selector, &native.selector) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same_selector {
                    cached.selector = native.selector.clone();
                }
                let same_qualifier = match (&cached.qualifier, &qualifier) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same_qualifier {
                    cached.qualifier = qualifier.clone();
                }
                cached.qualifier_recheck = qualifier_recheck;
                cached.subgroup32 = subgroup32;
                cached.base_state = state;
                cached.static_uses = static_uses;
                cached.private_banks = private_banks;
                cached.emit_immutable_root = emit_immutable_root;
            } else {
                self.cached = Some(CachedPacket {
                    source: Arc::downgrade(input.source),
                    active_slots,
                    banks: cached_banks,
                    windows: input.operands.windows.clone(),
                    material: Arc::downgrade(input.material),
                    words: input.words,
                    driver_patch: input.driver_patch,
                    patch_first_group: input.patch_first_group,
                    runtime_directory: input.runtime_directory,
                    partial_descriptors,
                    mapping_revision,
                    witnesses: input.witnesses.clone(),
                    null_checks: null_checks.clone(),
                    holes: holes.clone(),
                    artifact: input.artifact.clone(),
                    graphics_request: input.graphics_request,
                    rate_selector: input.rate_selector,
                    layout: input.layout.clone(),
                    material_native: material.clone(),
                    selector: native.selector.clone(),
                    qualifier: qualifier.clone(),
                    qualifier_recheck,
                    subgroup32,
                    base_state: state,
                    static_uses,
                    private_banks,
                    emit_immutable_root,
                });
            }
        } else {
            self.cached = None;
        }
        let packet = Arc::new(StagePacket {
            witnesses: input.witnesses.clone(),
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
            subgroup32,
            scene,
            scene_origin_reader: facts.origin_reader,
        });
        Ok(packet)
    }
}
