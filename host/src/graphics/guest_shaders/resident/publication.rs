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
                let mut uses: smallvec::SmallVec<[PhysicalUse; 8]> = smallvec::SmallVec::new();
                let mut checks: smallvec::SmallVec<[nvn::NullCheck; 4]> = smallvec::SmallVec::new();
                let image = input.material.lookup(
                    input.runtime_directory,
                    &cache.directories,
                    device,
                    &mut uses,
                    &mut checks,
                )?;
                self.image = image;
                self.uses = match uses.len() {
                    0 => nvn::PhysicalInputs::default(),
                    1 => nvn::PhysicalInputs::single(uses.pop().unwrap()),
                    _ => uses.into_vec().into(),
                };
                self.proof = proof;
                self.checks = if checks.is_empty() {
                    empty_null_checks()
                } else {
                    checks.into_vec().into()
                };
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
        checked_revision: std::sync::atomic::AtomicU64,
    }

    impl Clone for MappingProof {
        fn clone(&self) -> Self {
            Self {
                cut: self.cut,
                checked_revision: std::sync::atomic::AtomicU64::new(
                    self.checked_revision
                        .load(std::sync::atomic::Ordering::Relaxed),
                ),
            }
        }
    }

    impl MappingProof {
        pub fn capture(device: &Device) -> Self {
            let cut = device.mapping_cut();
            Self {
                cut,
                checked_revision: std::sync::atomic::AtomicU64::new(cut.0),
            }
        }

        /// The consumer's admitted cut contains every row this proof's
        /// product could supply. An older consumer cut proves nothing about
        /// the product's own currency, so callers keep the product.
        pub fn admitted_by(&self, device: &Device) -> bool {
            let cut = device.mapping_cut();
            self.cut.0 <= cut.0 && self.cut.1 <= cut.1
        }

        pub fn current<'a>(
            &self,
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
            &self,
            device: &Device,
            holes: &[nvn::MapVacancy],
            mappings_current: impl FnOnce() -> bool,
        ) -> bool {
            let cut = device.mapping_cut();
            if self.cut.0 > cut.0 || self.cut.1 > cut.1 {
                return false;
            }
            let revision = device.mapping_revision();
            if (self
                .checked_revision
                .load(std::sync::atomic::Ordering::Relaxed)
                == revision
                || mappings_current())
                && holes.iter().all(nvn::MapVacancy::current)
            {
                self.checked_revision
                    .store(revision, std::sync::atomic::Ordering::Relaxed);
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
pub(super) use windows::SharedWindows;

const CACHED_PACKET_LRU: usize = 8;
const SHARED_TEMPLATE_LIMIT: usize = 256;
const TEMPLATE_BUCKET_LIMIT: usize = 8;

fn empty_null_checks() -> Arc<[nvn::NullCheck]> {
    static EMPTY: std::sync::OnceLock<Arc<[nvn::NullCheck]>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| Arc::from([])).clone()
}

fn empty_holes() -> Arc<[nvn::MapVacancy]> {
    static EMPTY: std::sync::OnceLock<Arc<[nvn::MapVacancy]>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| Arc::from([])).clone()
}

#[inline]
fn hash_windows(windows: &[roots::Window]) -> u64 {
    use std::hash::Hasher;
    let mut h = platform::fast_hash::FastHasher::default();
    h.write_usize(windows.len());
    for w in windows {
        h.write_u64(w.range.address);
        h.write_u64(w.range.size);
        h.write_u32(w.access);
    }
    h.finish()
}

#[inline]
fn template_key(
    source_ptr: usize,
    material_ptr: usize,
    artifact_ptr: usize,
    active_slots: u32,
    windows_hash: u64,
    runtime_directory: bool,
) -> u64 {
    use std::hash::Hasher;
    let mut h = platform::fast_hash::FastHasher::default();
    h.write_usize(source_ptr);
    h.write_usize(material_ptr);
    h.write_usize(artifact_ptr);
    h.write_u32(active_slots);
    h.write_u64(windows_hash);
    h.write_u8(u8::from(runtime_directory));
    h.finish()
}

thread_local! {
    static SCRATCH_PUB: std::cell::RefCell<nvn::DataPublication> =
        std::cell::RefCell::new(nvn::DataPublication::default());
}

#[derive(Default)]
struct TemplateTable {
    buckets: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[Arc<CachedPacket>; 2]>>,
    order: std::collections::VecDeque<u64>,
    count: usize,
}

/// Shared per-`StageTemplate` packet-template cache decoupled from `StageSite`
/// and control-memory slot matching. Hash-indexed by `(source, material, artifact,
/// active_slots, windows_hash, runtime_directory)` so draws with different per-object
/// UBO offsets in the same pool hit in O(1) across all parallel `nvn-record-*` workers
/// without `StageSite::publication` locks.
#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct TemplateCache {
    entries: std::sync::RwLock<TemplateTable>,
}

impl TemplateCache {
    pub(in crate::graphics::guest_shaders) fn try_materialize(
        &self,
        input: &PacketInputs<'_>,
        device: &Device,
    ) -> Option<Arc<StagePacket>> {
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let windows_hash = hash_windows(&input.operands.windows);
        let key = template_key(
            Arc::as_ptr(input.source) as usize,
            Arc::as_ptr(input.material) as usize,
            Arc::as_ptr(input.artifact) as usize,
            active_slots,
            windows_hash,
            input.runtime_directory,
        );
        let matched = {
            let table = self.entries.read().ok()?;
            let bucket = table.buckets.get(&key)?;
            let mut found = None;
            for entry in bucket.iter() {
                if entry.matches_inputs(input, active_slots, windows_hash, device)
                    && entry.mappings_current(device)
                {
                    found = Some(entry.clone());
                    break;
                }
            }
            found?
        };
        matched.materialize(input, device, None)
    }

    fn remember(&self, entry: Arc<CachedPacket>) {
        let key = entry.template_key;
        let mut dropped: smallvec::SmallVec<[Arc<CachedPacket>; 8]> = smallvec::SmallVec::new();
        {
            let Ok(mut guard) = self.entries.write() else {
                return;
            };
            let table = &mut *guard;
            if let Some(bucket) = table.buckets.get_mut(&key) {
                let mut i = 0;
                while i < bucket.len() {
                    let old = &bucket[i];
                    let dead = !old.is_live();
                    let duplicate = !dead
                        && old.source.as_ptr() == entry.source.as_ptr()
                        && old.material.as_ptr() == entry.material.as_ptr()
                        && Arc::ptr_eq(&old.artifact, &entry.artifact)
                        && old.layout.same_owner(&entry.layout)
                        && old.active_slots == entry.active_slots
                        && old.runtime_directory == entry.runtime_directory
                        && old.driver_patch == entry.driver_patch
                        && old.patch_first_group == entry.patch_first_group
                        && old.graphics_request == entry.graphics_request
                        && old.rate_selector == entry.rate_selector
                        && old.windows_hash == entry.windows_hash
                        && old.same_bank_shape(&entry)
                        && (Arc::ptr_eq(&old.windows, &entry.windows)
                            || old.windows.as_ref() == entry.windows.as_ref());
                    if dead || duplicate {
                        dropped.push(bucket.swap_remove(i));
                        table.count -= 1;
                    } else {
                        i += 1;
                    }
                }
                while bucket.len() >= TEMPLATE_BUCKET_LIMIT {
                    dropped.push(bucket.remove(0));
                    table.count -= 1;
                }
                bucket.push(entry);
                table.count += 1;
            } else {
                let mut bucket = smallvec::SmallVec::new();
                bucket.push(entry);
                table.buckets.insert(key, bucket);
                table.order.push_back(key);
                table.count += 1;
            }
            while table.count > SHARED_TEMPLATE_LIMIT && table.order.len() > 1 {
                let Some(old_key) = table.order.pop_front() else {
                    break;
                };
                if old_key == key {
                    table.order.push_back(old_key);
                    continue;
                }
                if let Some(mut bucket) = table.buckets.remove(&old_key) {
                    table.count -= bucket.len();
                    dropped.extend(bucket.drain(..));
                }
            }
        }
        // Drop evicted/dead `Arc<CachedPacket>`s after releasing the write lock.
        drop(dropped);
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Publication {
    banks: [banks::Binding; n::CBUF_COUNT],
    windows: windows::Windows,
    lookup: lookup::Lookup,
    root: nvn::DataPublication,
    qualifier: qualifier::Qualifier,
    facts: Option<Facts>,
    cached: Vec<Arc<CachedPacket>>,
}
#[derive(Clone, Copy)]
enum CachedBank {
    Ignored,
    Private,
    IgnoredBytes,
    Empty,
    EmptyBytes,
    Source { offset: usize, len: usize },
    /// Exact guest range (fallback when no contiguous pool BindingSpan exists).
    GuestExact(Range),
    /// Pool-span match: matches ANY non-empty `Bank::Guest(Range)` inside `[start, end)`.
    GuestSpan { start: u64, end: u64 },
}
impl CachedBank {
    #[inline]
    fn matches(self, bank: &Bank) -> bool {
        match (self, bank) {
            (Self::Ignored, _) => true,
            (Self::Private, Bank::Bytes(b)) => b.len() > 0,
            (Self::IgnoredBytes, Bank::Bytes(_)) => true,
            (Self::Empty, Bank::Empty) => true,
            (Self::Empty, Bank::Guest(r)) => r.address == 0 || r.size == 0,
            (Self::EmptyBytes, Bank::Bytes(b)) => b.len() == 0,
            (Self::Source { offset, len }, Bank::Source { offset: o, len: l }) => {
                offset == *o && len == *l
            }
            (Self::GuestExact(range), Bank::Guest(other)) => range == *other,
            (Self::GuestSpan { start, end }, Bank::Guest(other)) => {
                other.address != 0
                    && other.size != 0
                    && other.address >= start
                    && other
                        .address
                        .checked_add(other.size)
                        .is_some_and(|hi| hi <= end)
            }
            _ => false,
        }
    }

    #[inline]
    fn same_shape(self, other: Self) -> bool {
        match (self, other) {
            (Self::Ignored, Self::Ignored)
            | (Self::Private, Self::Private)
            | (Self::IgnoredBytes, Self::IgnoredBytes)
            | (Self::Empty, Self::Empty)
            | (Self::EmptyBytes, Self::EmptyBytes) => true,
            (Self::Source { offset: a, len: b }, Self::Source { offset: c, len: d }) => {
                a == c && b == d
            }
            (Self::GuestExact(a), Self::GuestExact(b)) => a == b,
            (Self::GuestSpan { start: a, end: b }, Self::GuestSpan { start: c, end: d }) => {
                a == c && b == d
            }
            _ => false,
        }
    }
}

/// Slab-free cached packet template: retains ZERO ReBAR slab `Arc<Buffer>`
/// references across frames, materializing fresh transient slices on hit.
struct CachedPacket {
    template_key: u64,
    windows_hash: u64,
    source: std::sync::Weak<n::Source>,
    active_slots: u32,
    banks: [CachedBank; n::CBUF_COUNT],
    windows: Arc<[roots::Window]>,
    material: std::sync::Weak<Material>,
    driver_patch: Option<(u64, u64)>,
    patch_first_group: bool,
    runtime_directory: bool,
    partial_descriptors: bool,
    proof: MappingProof,
    witnesses: Arc<[DescriptorWitness]>,
    null_checks: Arc<[nvn::NullCheck]>,
    holes: Arc<[nvn::MapVacancy]>,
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
    private_banks: smallvec::SmallVec<[banks::PrivateSpec; 2]>,
    guest_spans: smallvec::SmallVec<[banks::GuestSpanSpec; 4]>,
    emit_immutable_root: bool,
}
impl CachedPacket {
    fn is_live(&self) -> bool {
        self.source.strong_count() != 0 && self.material.strong_count() != 0
    }

    fn same_bank_shape(&self, other: &Self) -> bool {
        let mut mask = self.active_slots | other.active_slots;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if !self.banks[slot].same_shape(other.banks[slot]) {
                return false;
            }
        }
        true
    }

    fn matches_inputs(
        &self,
        input: &PacketInputs<'_>,
        active_slots: u32,
        windows_hash: u64,
        device: &Device,
    ) -> bool {
        if self.windows_hash != windows_hash
            || self.active_slots != active_slots
            || self.source.as_ptr() != Arc::as_ptr(input.source)
            || self.material.as_ptr() != Arc::as_ptr(input.material)
            || !Arc::ptr_eq(&self.artifact, input.artifact)
            || !self.layout.same_owner(input.layout)
            || !Arc::ptr_eq(&self.witnesses, input.witnesses)
            || self.driver_patch != input.driver_patch
            || self.patch_first_group != input.patch_first_group
            || self.runtime_directory != input.runtime_directory
            || self.partial_descriptors != device.caps().partial_descriptors
            || self.graphics_request != input.graphics_request
            || self.rate_selector != input.rate_selector
        {
            return false;
        }
        let mut mask = active_slots;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if !self.banks[slot].matches(&input.operands.banks.banks[slot]) {
                return false;
            }
        }
        Arc::ptr_eq(&self.windows, &input.operands.windows)
            || self.windows.as_ref() == input.operands.windows.as_ref()
    }

    fn mappings_current(&self, device: &Device) -> bool {
        self.proof
            .current(device, self.static_uses.iter(), &self.null_checks, &self.holes)
            && self.guest_spans.iter().all(|g| g.span.current(device))
    }

    fn materialize(
        &self,
        input: &PacketInputs<'_>,
        device: &Device,
        qualifier_cache: Option<&mut qualifier::Qualifier>,
    ) -> Option<Arc<StagePacket>> {
        let mut state = self.base_state.clone();
        state.flags = input.words.flags;
        state.alpha_reference = input.words.alpha_reference;
        state.first_mesh_group = input.words.first_mesh_group;
        let mut transient_slices: smallvec::SmallVec<[PhysicalSlice; 4]> = smallvec::SmallVec::new();
        let mut dynamic_guest_uses: smallvec::SmallVec<[nvn::PhysicalInputs; 4]> =
            smallvec::SmallVec::new();
        for spec in &self.guest_spans {
            let slot = spec.slot as usize;
            let Bank::Guest(range) = input.operands.banks.banks[slot] else {
                return None;
            };
            let slice = spec.span.bind(device, range.address, range.size)?;
            state.constants[slot] = constant(slice.address(), slice.size()).ok()?;
            let bank_uses = banks::dynamic_guest_inputs(
                &spec.span,
                &slice,
                range,
                spec.native_prefix,
                spec.fixed.as_ref(),
            )
            .ok()?;
            if !bank_uses.is_empty() {
                dynamic_guest_uses.push(bank_uses);
            }
        }
        let (address, immutable_root) = SCRATCH_PUB.with(|cell| {
            let mut pub_scratch = cell.borrow_mut();
            for spec in &self.private_banks {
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
                        &mut pub_scratch,
                        device,
                        prefix,
                        spec.fixed.as_ref(),
                        spec.ignored,
                    )
                    .ok()?;
                state.constants[slot] =
                    banks::immutable_constant(slice.address(), slice.size()).ok()?;
                transient_slices.push(slice);
            }
            let root_words = state.words();
            let (root_slice, immutable_root) = if self.emit_immutable_root {
                pub_scratch.publish_root(device, root_words).ok()?
            } else {
                (
                    pub_scratch
                        .publish_rows(device, std::slice::from_ref(&root_words), |w| *w)
                        .ok()?,
                    None,
                )
            };
            let address = root_slice.address();
            transient_slices.push(root_slice);
            Some((address, immutable_root))
        })?;
        let bound_qualifier = if self.qualifier_recheck {
            if let Some(q_cache) = qualifier_cache {
                q_cache.bind(
                    self.selector.as_ref(),
                    input,
                    &state.constants,
                    device.page_table(),
                )
            } else {
                self.selector.as_ref().and_then(|selector| {
                    selector.bind(input, &state.constants, device.page_table().clone())
                })
            }
        } else {
            self.qualifier.clone()
        };
        let uses = if dynamic_guest_uses.is_empty() {
            nvn::PhysicalInputs::with_private_slices(&self.static_uses, &transient_slices)
        } else {
            let combined = nvn::PhysicalInputs::join(
                std::iter::once(self.static_uses.clone()).chain(dynamic_guest_uses),
            );
            nvn::PhysicalInputs::with_private_slices(&combined, &transient_slices)
        };
        Some(Arc::new(StagePacket {
            witnesses: self.witnesses.clone(),
            diagnostic_source: None,
            null_checks: self.null_checks.clone(),
            holes: self.holes.clone(),
            artifact: self.artifact.clone(),
            graphics_request: self.graphics_request,
            rate_selector: self.rate_selector,
            root: address,
            immutable_root,
            uses,
            layout: self.layout.clone(),
            material: self.material_native.clone(),
            qualifier: bound_qualifier,
            indirect_driver: None,
            driver_copy_words: 0,
            indirect_first_group: None,
            subgroup32: self.subgroup32,
            scene: None,
            scene_origin_reader: false,
        }))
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
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let windows_hash = hash_windows(&input.operands.windows);
        let Self {
            cached, qualifier, ..
        } = self;
        let mut dead: smallvec::SmallVec<[Arc<CachedPacket>; 4]> = smallvec::SmallVec::new();
        let mut idx = 0;
        let hit = loop {
            if idx >= cached.len() {
                drop(dead);
                return None;
            }
            if cached[idx].matches_inputs(input, active_slots, windows_hash, device) {
                if cached[idx].mappings_current(device) {
                    break idx;
                }
                dead.push(cached.remove(idx));
                continue;
            }
            if !cached[idx].is_live() {
                dead.push(cached.remove(idx));
                continue;
            }
            idx += 1;
        };
        if hit != 0 {
            cached[..=hit].rotate_right(1);
        }
        let packet = cached[0].materialize(input, device, Some(qualifier));
        drop(dead);
        packet
    }

    pub(in crate::graphics::guest_shaders) fn packet(
        &mut self,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        shared_templates: Option<&TemplateCache>,
        device: &mut Device,
    ) -> Result<Arc<StagePacket>, BootFault> {
        if let Some(packet) = self.try_cached(input, device) {
            return Ok(packet);
        }
        // `StageInvocation::packet` already checked `values.template.packets.try_materialize`
        // before acquiring `StageSite::publication`. `shared_templates` is used below to `remember`.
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
        let packet_proof = can_cache.then(|| MappingProof::capture(device));
        let mut groups: [nvn::PhysicalInputs; n::CBUF_COUNT + 3] = Default::default();
        let mut bank_uses = 0;
        let mut holes: smallvec::SmallVec<[nvn::MapVacancy; 4]> = smallvec::SmallVec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut scene_driver_use = None;
        let mut indirect_driver = None;
        let mut private_banks: smallvec::SmallVec<[banks::PrivateSpec; 2]> =
            smallvec::SmallVec::new();
        let mut guest_spans: smallvec::SmallVec<[banks::GuestSpanSpec; 4]> =
            smallvec::SmallVec::new();
        let mut transient_slices: smallvec::SmallVec<[PhysicalSlice; 4]> = smallvec::SmallVec::new();
        let mut dynamic_mask = 0u32;
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let mut cached_banks = [CachedBank::Ignored; n::CBUF_COUNT];
        let mut active = active_slots;
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            active &= active - 1;
            let fixed_reads = if facts.tagged || facts.origin_reader {
                None
            } else {
                facts
                    .read_ranges
                    .as_ref()
                    .and_then(|analysis| analysis.constant_read_ranges[slot].as_ref())
            };
            let bank = self.banks[slot].bind(
                slot,
                input,
                cache,
                device,
                facts.scene.is_some(),
                facts.prefixes[slot],
                fixed_reads,
                if facts.tagged {
                    None
                } else {
                    facts.read_ranges.as_ref().map(|a| a.compute_group_reads)
                },
                physical_driver_patch,
            )?;
            constants[slot] = bank.constant;
            let has_private_slice = bank.private_slice.is_some();
            if (has_private_slice || bank.uses.iter().next().is_some())
                && slot == 0
                && facts.scene.is_some()
            {
                scene_driver_use = Some(bank_uses);
            }
            if let Some(spec) = bank.private_spec {
                dynamic_mask |= 1 << slot;
                if can_cache {
                    private_banks.push(spec);
                    cached_banks[slot] = CachedBank::Private;
                }
            } else if can_cache {
                cached_banks[slot] = match &input.operands.banks.banks[slot] {
                    Bank::Empty => CachedBank::Empty,
                    Bank::Guest(range) if range.address == 0 || range.size == 0 => {
                        CachedBank::Empty
                    }
                    Bank::Guest(range) => {
                        if let Some(span) = bank.guest_span {
                            dynamic_mask |= 1 << slot;
                            let start = span.start();
                            let end = span.end();
                            guest_spans.push(banks::GuestSpanSpec {
                                slot: slot as u8,
                                span,
                                native_prefix: facts.prefixes[slot],
                                fixed: fixed_reads.cloned(),
                            });
                            CachedBank::GuestSpan { start, end }
                        } else {
                            CachedBank::GuestExact(*range)
                        }
                    }
                    Bank::Source { offset, len } => CachedBank::Source {
                        offset: *offset,
                        len: *len,
                    },
                    Bank::Bytes(_) if facts.prefixes[slot] == 0 => CachedBank::IgnoredBytes,
                    Bank::Bytes(_) => CachedBank::EmptyBytes,
                };
            }
            if let Some(slice) = bank.private_slice {
                bank_uses += 1;
                if can_cache {
                    transient_slices.push(slice);
                } else {
                    groups[slot] = nvn::PhysicalInputs::single(PhysicalUse {
                        range: slice,
                        write: false,
                        read_role: nvn::PhysicalReadRole::Uniform,
                    });
                }
            } else {
                bank_uses += bank.uses.len();
                groups[slot] = bank.uses;
            }
            holes.extend(bank.holes.iter().cloned());
            indirect_driver = indirect_driver.or(bank.indirect);
        }
        let windows = self
            .windows
            .bind(&input.operands.windows, &cache.windows, device)?;
        let window_start = bank_uses;
        holes.extend(windows.holes.iter().cloned());
        let scene_windows = window_start..window_start + windows.uses.len();
        let (image, lookup_uses, null_checks) = self.lookup.bind(input, cache, device)?;
        groups[n::CBUF_COUNT] = windows.uses.clone();
        groups[n::CBUF_COUNT + 1] = lookup_uses.clone();
        let null_checks = null_checks.clone();
        let memory = (device.page_table_bda(), device.page_table_l1_entries());
        let state = roots::state(constants, memory, image, facts.fault, input.words);
        let root_words = state.words();
        let emit_immutable_root =
            device.generated_commands_enabled() && input.graphics_request.is_some() && can_cache;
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
        let (static_uses, uses) = if can_cache {
            // Join ONLY invariant physical uses (Source/GuestExact banks, declared
            // buffer owners, and lookup) ONCE. Transient ReBAR slices and dynamic
            // GuestSpan banks stay out of `static_uses` so `CachedPacket` is shared
            // across per-draw UBO offsets and never pins a slab across frames.
            let windows_uses = std::mem::take(&mut groups[n::CBUF_COUNT]);
            let lookup_uses = std::mem::take(&mut groups[n::CBUF_COUNT + 1]);
            let mut static_slots = active_slots & !dynamic_mask;
            let static_groups = std::iter::from_fn(|| {
                if static_slots == 0 {
                    return None;
                }
                let slot = static_slots.trailing_zeros() as usize;
                static_slots &= static_slots - 1;
                Some(std::mem::take(&mut groups[slot]))
            })
            .chain([windows_uses, lookup_uses]);
            let static_uses = nvn::PhysicalInputs::join(static_groups);
            let mut dyn_guest_slots = active_slots & dynamic_mask;
            let mut dyn_groups: smallvec::SmallVec<[nvn::PhysicalInputs; 4]> =
                smallvec::SmallVec::new();
            while dyn_guest_slots != 0 {
                let slot = dyn_guest_slots.trailing_zeros() as usize;
                dyn_guest_slots &= dyn_guest_slots - 1;
                let g = std::mem::take(&mut groups[slot]);
                if !g.is_empty() {
                    dyn_groups.push(g);
                }
            }
            transient_slices.push(root);
            let uses = if dyn_groups.is_empty() {
                nvn::PhysicalInputs::with_private_slices(&static_uses, &transient_slices)
            } else {
                let combined = nvn::PhysicalInputs::join(
                    std::iter::once(static_uses.clone()).chain(dyn_groups),
                );
                nvn::PhysicalInputs::with_private_slices(&combined, &transient_slices)
            };
            (Some(static_uses), uses)
        } else {
            groups[n::CBUF_COUNT + 2] = nvn::PhysicalInputs::single(PhysicalUse {
                range: root,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            });
            (None, nvn::PhysicalInputs::join(groups))
        };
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
        let holes: Arc<[nvn::MapVacancy]> = if holes.is_empty() {
            empty_holes()
        } else {
            holes.sort_unstable_by_key(nvn::MapVacancy::identity);
            holes.dedup_by_key(|hole| hole.identity());
            holes.into_vec().into()
        };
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
                        CachedBank::Empty | CachedBank::Source { .. } | CachedBank::GuestExact(_)
                    ) {
                        return true;
                    }
                }
                false
            });
        if let Some(static_uses) = static_uses {
            let partial_descriptors = device.caps().partial_descriptors;
            let proof = packet_proof.unwrap();
            let windows_hash = hash_windows(&input.operands.windows);
            let key = template_key(
                Arc::as_ptr(input.source) as usize,
                Arc::as_ptr(input.material) as usize,
                Arc::as_ptr(input.artifact) as usize,
                active_slots,
                windows_hash,
                input.runtime_directory,
            );
            let entry = Arc::new(CachedPacket {
                template_key: key,
                windows_hash,
                source: Arc::downgrade(input.source),
                active_slots,
                banks: cached_banks,
                windows: input.operands.windows.clone(),
                material: Arc::downgrade(input.material),
                driver_patch: input.driver_patch,
                patch_first_group: input.patch_first_group,
                runtime_directory: input.runtime_directory,
                partial_descriptors,
                proof,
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
                guest_spans,
                emit_immutable_root,
            });
            if let Some(templates) = shared_templates {
                templates.remember(entry.clone());
            }
            self.cached.retain(|old| old.is_live());
            if self.cached.len() >= CACHED_PACKET_LRU {
                self.cached.pop();
            }
            self.cached.insert(0, entry);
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
