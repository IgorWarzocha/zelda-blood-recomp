//! Resolve a stage's reachable image reads at this operation's byte cut.
//! Keep guest loads and ordinals unchanged while linking the reachable views.
use super::*;
use crate::graphics::guest_memory::raw_words::WordLoan;
use std::collections::HashSet;
use std::sync::OnceLock;
mod materials {
    //! Link the original operation-local material choices once, preserving exact
    //! image rows and sparse selection whether preparation is required or optional.
    use super::*;

    impl AliasPoint {
        pub(in crate::graphics::guest_memory::residency::aliases) fn link_slice(
            &self,
            selected: &mut [Option<Vec<usize>>],
            device: &mut nvn::Device,
            images: &mut LinkImages<'_>,
        ) -> Result<Prepared, BootFault> {
            self.link_with_slice(selected, images, |material, selected| {
                material.resolve(device, selected).map(Some).map_err(fault)
            })?
            .ok_or_else(|| fault("required ordered material is unavailable"))
        }

        /// A cold selected row is realized at this ordered point, the same work
        /// an unconditional body performs. A realization error stays with the
        /// original CPU condition and fault owner, never with the gated body.
        pub(in crate::graphics::guest_memory::residency::aliases) fn link_ready(
            &self,
            selected: Vec<Option<Vec<usize>>>,
            device: &mut nvn::Device,
            images: &mut LinkImages<'_>,
        ) -> Result<Result<Prepared, &'static str>, BootFault> {
            let mut selected = selected;
            let mut unavailable = "selected-material-cold";
            let result = self.link_with_slice(&mut selected, images, |material, selected| {
                if let Some(binding) = material.resolve_ready(selected).map_err(fault)? {
                    return Ok(Some(binding));
                }
                if selected.is_none() {
                    unavailable = "selected-input-unavailable";
                    return Ok(None);
                }
                Ok(material.resolve(device, selected).ok())
            })?;
            Ok(result.ok_or(unavailable))
        }

        fn link_with_slice(
            &self,
            selected: &mut [Option<Vec<usize>>],
            images: &mut LinkImages<'_>,
            mut resolve: impl FnMut(
                &nvn::DescriptorMaterial,
                Option<&[usize]>,
            ) -> Result<Option<nvn::MaterialBinding>, BootFault>,
        ) -> Result<Option<Prepared>, BootFault> {
            let materials = self.materials();
            if selected.len() != materials.len() {
                return Err(fault("ordered material selection changed original groups"));
            }
            let mut bindings = Vec::new();
            let mut groups = Vec::with_capacity(selected.len());
            for (group, selected) in materials.iter().zip(selected.iter_mut()) {
                if group.material.ordered_count() != 0 {
                    let Some(binding) = resolve(&group.material, selected.as_deref())? else {
                        return Ok(None);
                    };
                    let surfaces = binding.selected_surfaces();
                    let (replacement, read_cache, filtered) =
                        images.resolve(binding.material(), surfaces.as_deref())?;
                    groups.push(Operands::Ordered {
                        replacement,
                        read_cache,
                        surfaces: (!filtered).then_some(surfaces).flatten(),
                    });
                    bindings.push(binding);
                    continue;
                }
                let surfaces = selected.take().map(|slots| {
                    let mut ids: Vec<_> = slots
                        .into_iter()
                        .filter_map(|slot| group.material.texture_identity(slot))
                        .collect();
                    ids.sort_unstable();
                    ids.dedup();
                    ids
                });
                groups.push(Operands::Existing(surfaces));
            }
            Ok(Some(Prepared {
                groups: groups.into(),
                bindings,
            }))
        }
    }
}
use super::rows::{Effect, Group};

#[derive(Clone)]
pub(super) struct Bound {
    pub material: nvn::DescriptorMaterial,
    pub effects: Arc<[Arc<Effect>]>,
    pub read_cache: Option<Arc<material::MaterialReadCache>>,
    pub qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
}

/// Shared immutable payload of a worker-prepared `Preselected` result so
/// `AliasPoint::clone_reindexed` clones it in O(1) via a single `Arc::clone`.
pub(super) struct PreselectedData {
    pub(super) words: smallvec::SmallVec<[(u64, u32); 8]>,
    pub(super) strided: smallvec::SmallVec<[(u64, u32, u64); 2]>,
    pub(super) whole_program_safe: bool,
    pub(super) mapping_revision: AtomicU64,
    pub(super) image_epoch: AtomicU64,
    pub(super) mapping: MappingProof,
    pub(super) missing_surfaces: Box<[u64]>,
    pub(super) groups: Arc<[Operands]>,
    /// `(material_index, chosen_slots)` for every group with `ordered_count() != 0`,
    /// letting cached programs reuse `Preselected` across frames via O(1)
    /// `DescriptorMaterial::resolve_ready` after initial `bindings` are moved.
    pub(super) ordered_slots: Option<Arc<[(usize, Option<Box<[usize]>>)]>>,
}

/// Worker-prepared static CPU-authored selector result, validated on
/// `nvn-queue-progr` via O(1) writer-disjointness + word checks.
#[derive(Clone)]
pub(super) struct Preselected {
    pub(super) data: Arc<PreselectedData>,
    bindings: Vec<nvn::MaterialBinding>,
}

impl std::ops::Deref for Preselected {
    type Target = PreselectedData;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

impl Preselected {
    #[inline]
    pub(super) fn requalify(&self, images: &LinkImages<'_>) -> bool {
        let rev = images.pools.descriptor_map_revision();
        let epoch = images.registry.install_epoch();
        let prev_rev = self.mapping_revision.load(Ordering::Relaxed);
        let prev_epoch = self.image_epoch.load(Ordering::Relaxed);
        if prev_rev == rev && prev_epoch == epoch {
            return true;
        }
        if prev_epoch != epoch
            && !self.missing_surfaces.is_empty()
            && images
                .registry
                .any_installed_since(prev_epoch, epoch, &self.missing_surfaces)
        {
            return false;
        }
        if !self.mapping.current() {
            return false;
        }
        if prev_rev != rev {
            self.mapping_revision.store(rev, Ordering::Relaxed);
        }
        if prev_epoch != epoch {
            self.image_epoch.store(epoch, Ordering::Relaxed);
        }
        true
    }

    fn take_or_resolve_bindings(
        &mut self,
        materials: &[Bound],
    ) -> Option<Vec<nvn::MaterialBinding>> {
        let Some(ordered_slots) = self.ordered_slots.as_deref() else {
            return Some(Vec::new());
        };
        if !self.bindings.is_empty() {
            return Some(std::mem::take(&mut self.bindings));
        }
        let mut out = Vec::with_capacity(ordered_slots.len());
        for (mat_idx, slots) in ordered_slots {
            let binding = materials[*mat_idx]
                .material
                .resolve_ready(slots.as_deref())
                .ok()??;
            out.push(binding);
        }
        Some(out)
    }
}

pub(in crate::graphics::guest_memory) struct AliasPoint {
    pub(super) index: usize,
    pub(super) source_point: usize,
    pub(super) raw_writers: OnceLock<RawWriters>,
    pub(super) selection: bool,
    pub(super) images: Option<Arc<Effect>>,
    pub(super) materials: Option<Arc<[Bound]>>,
    pub(super) writers: Option<replicas::WriterProof>,
    pub(super) selector_writers: OnceLock<ImageWriters>,
    pub(super) raw_buckets: [u64; 4],
    pub(super) raw_pools: planes::PoolSet,
    pub(super) raw_chunks: planes::ImageChunkMap,
    pub(super) raw_pools_complete: bool,
    pub(super) has_raw_writes: bool,
    pub(super) raw_envelope: Option<Range<u64>>,
    /// Cached `accepted.current.image_insert_gen()` at which this point's raw
    /// accesses were proven disjoint from all accepted live images (0 = uncached).
    pub(super) clean_accepted_gen: AtomicU64,
    pub(super) preselected: std::sync::Mutex<Option<Preselected>>,
}

struct CachedMaterial {
    source: std::sync::Weak<dyn Send + Sync>,
    effects: Arc<[Arc<Effect>]>,
    read_cache: Option<Arc<material::MaterialReadCache>>,
    mapping: MappingProof,
    has_missing: bool,
    checked_epoch: (u64, u64),
}

struct CachedSegment {
    source: std::sync::Weak<dyn Send + Sync>,
    effect: Option<Arc<Effect>>,
    mapping: MappingProof,
    has_missing: bool,
    checked_epoch: (u64, u64),
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct LinkImagesCache {
    effects: platform::fast_hash::FastHashMap<usize, CachedMaterial>,
    segments: platform::fast_hash::FastHashMap<(usize, bool), CachedSegment>,
}

enum LinkCacheRef<'a> {
    Borrowed(&'a mut LinkImagesCache),
    Owned(LinkImagesCache),
}

impl LinkCacheRef<'_> {
    #[inline]
    fn get_mut(&mut self) -> &mut LinkImagesCache {
        match self {
            Self::Borrowed(c) => c,
            Self::Owned(c) => c,
        }
    }
}

pub(in crate::graphics::guest_memory) struct LinkImages<'a> {
    registry: &'a Registry,
    pools: &'a Pools,
    cache: LinkCacheRef<'a>,
}

impl<'a> LinkImages<'a> {
    pub(in crate::graphics::guest_memory) fn new(registry: &'a Registry, pools: &'a Pools) -> Self {
        Self {
            registry,
            pools,
            cache: LinkCacheRef::Owned(LinkImagesCache::default()),
        }
    }

    pub(in crate::graphics::guest_memory) fn with_cache(
        registry: &'a Registry,
        pools: &'a Pools,
        cache: &'a mut LinkImagesCache,
    ) -> Self {
        if cache.effects.len() > 4096 {
            cache
                .effects
                .retain(|_, entry| entry.source.strong_count() != 0 && entry.mapping.current());
            if cache.effects.len() > 4096 {
                cache.effects.clear();
            }
        }
        if cache.segments.len() > 8192 {
            cache
                .segments
                .retain(|_, entry| entry.source.strong_count() != 0 && entry.mapping.current());
            if cache.segments.len() > 8192 {
                cache.segments.clear();
            }
        }
        Self {
            registry,
            pools,
            cache: LinkCacheRef::Borrowed(cache),
        }
    }

    fn resolve(
        &mut self,
        material: &nvn::DescriptorMaterial,
        selected_surfaces: Option<&[u64]>,
    ) -> Result<
        (
            Arc<[Arc<Effect>]>,
            Option<Arc<material::MaterialReadCache>>,
            bool,
        ),
        BootFault,
    > {
        if selected_surfaces == Some(&[]) {
            return Ok((Arc::from([]), None, true));
        }
        let epoch = (
            self.registry.install_epoch(),
            self.pools.descriptor_map_revision(),
        );
        let cache = self.cache.get_mut();
        if let Some(full) = cache.effects.get_mut(&material.identity())
            && full.source.strong_count() != 0
            && (full.checked_epoch == epoch || (!full.has_missing && full.mapping.current()))
        {
            full.checked_epoch = epoch;
            return Ok((full.effects.clone(), full.read_cache.clone(), false));
        }
        let writers_only = material.ordered_count() != 0;
        let mut matched = Vec::new();
        let mut missing = Vec::new();
        let mut full_mappings = Vec::new();
        let mut full_has_missing = false;
        let surf_bounds = selected_surfaces.and_then(|s| Some((s[0], *s.last()?)));
        for source_effect in material.texture_effects() {
            if let (Some(surfaces), Some((min_id, max_id))) = (selected_surfaces, surf_bounds) {
                let Some(first) = source_effect.accesses().first() else {
                    continue;
                };
                let sid = first.surface.identity();
                if sid < min_id || sid > max_id {
                    continue;
                }
                if surfaces.len() == 1 {
                    if sid != min_id {
                        continue;
                    }
                } else if surfaces.binary_search(&sid).is_err() {
                    continue;
                }
            }
            let rows = nvn::TextureEffectRows::from(source_effect);
            let key = (rows.identity(), writers_only);
            if let Some(cached) = cache.segments.get_mut(&key)
                && cached.source.strong_count() != 0
                && (cached.checked_epoch == epoch
                    || (!cached.has_missing && cached.mapping.current()))
            {
                cached.checked_epoch = epoch;
                if let Some(effect) = &cached.effect {
                    matched.push(effect.clone());
                }
                if selected_surfaces.is_none() {
                    full_mappings.push(cached.mapping.clone());
                    full_has_missing |= cached.has_missing;
                }
            } else {
                missing.push((key, rows));
            }
        }
        if !missing.is_empty() {
            let mut entries = self.registry.0.lock().map_err(fault)?;
            let pools = self.pools.geometry();
            for (key, rows) in missing {
                let product = entries.effect_rows(pools, rows, writers_only)?;
                let stored = (product.effect.len() != 0).then_some(product.effect);
                if let Some(effect) = &stored {
                    matched.push(effect.clone());
                }
                if selected_surfaces.is_none() {
                    full_mappings.push(product.mapping.clone());
                    full_has_missing |= product.missing;
                }
                cache.segments.insert(
                    key,
                    CachedSegment {
                        source: rows.downgrade(),
                        effect: stored,
                        mapping: product.mapping,
                        has_missing: product.missing,
                        checked_epoch: epoch,
                    },
                );
            }
        }
        let result = rows::material(matched);
        let read_cache = material::MaterialReadCache::for_effects(&result);
        if selected_surfaces.is_none() {
            cache.effects.insert(
                material.identity(),
                CachedMaterial {
                    source: material.lifetime_key().1,
                    effects: result.clone(),
                    read_cache: read_cache.clone(),
                    mapping: MappingProof::join(full_mappings),
                    has_missing: full_has_missing,
                    checked_epoch: epoch,
                },
            );
            Ok((result, read_cache, false))
        } else {
            Ok((result, read_cache, true))
        }
    }
}

pub(super) struct Prepared {
    groups: Arc<[Operands]>,
    pub bindings: Vec<nvn::MaterialBinding>,
}

pub(super) enum Operands {
    Ordered {
        replacement: Arc<[Arc<Effect>]>,
        read_cache: Option<Arc<material::MaterialReadCache>>,
        // Predicate admission moves the native bindings into LaunchMaterials
        // before applying the selected alias effects.
        surfaces: Option<Arc<[u64]>>,
    },
    Existing(Option<Vec<u64>>),
}

pub(super) type StridedCacheKey = (u64, u32, u64, u32, u32, u32);

pub(super) struct WordCache {
    map: platform::fast_hash::FastHashMap<u64, u32>,
    min: u64,
    max: u64,
}

impl Default for WordCache {
    fn default() -> Self {
        Self {
            map: Default::default(),
            min: u64::MAX,
            max: 0,
        }
    }
}

impl WordCache {
    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.min = u64::MAX;
        self.max = 0;
    }

    #[inline]
    pub(super) fn get(&self, addr: u64) -> Option<u32> {
        self.map.get(&addr).copied()
    }

    #[inline]
    pub(super) fn insert(&mut self, addr: u64, word: u32) {
        self.min = self.min.min(addr);
        self.max = self.max.max(addr.saturating_add(4));
        self.map.insert(addr, word);
    }

    pub(super) fn invalidate_ranges(&mut self, ranges: &[Range<u64>]) {
        if self.map.is_empty() {
            return;
        }
        if !ranges
            .iter()
            .any(|r| r.start < self.max && self.min < r.end)
        {
            return;
        }
        self.map.retain(|&addr, _| {
            let end = addr.saturating_add(4);
            !ranges.iter().any(|r| r.start < end && addr < r.end)
        });
        if self.map.is_empty() {
            self.min = u64::MAX;
            self.max = 0;
        }
    }
}

pub(super) struct StridedCache {
    map: platform::fast_hash::FastHashMap<StridedCacheKey, smallvec::SmallVec<[u32; 32]>>,
    min: u64,
    max: u64,
}

impl Default for StridedCache {
    fn default() -> Self {
        Self {
            map: Default::default(),
            min: u64::MAX,
            max: 0,
        }
    }
}

impl StridedCache {
    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.min = u64::MAX;
        self.max = 0;
    }

    #[inline]
    fn span(physical: u64, step: u32, count: u64) -> (u64, u64) {
        if count == 0 {
            return (physical, physical);
        }
        let end = physical
            .saturating_add((count - 1).saturating_mul(u64::from(step)))
            .saturating_add(4);
        (physical, end)
    }

    pub(super) fn invalidate_ranges(&mut self, ranges: &[Range<u64>]) {
        if self.map.is_empty() {
            return;
        }
        if !ranges
            .iter()
            .any(|r| r.start < self.max && self.min < r.end)
        {
            return;
        }
        self.map.retain(|&(physical, step, count, ..), _| {
            let (start, end) = Self::span(physical, step, count);
            !ranges.iter().any(|r| r.start < end && start < r.end)
        });
        if self.map.is_empty() {
            self.min = u64::MAX;
            self.max = 0;
        }
    }
}

impl AliasPoint {
    #[inline]
    pub(super) fn materials(&self) -> &[Bound] {
        self.materials.as_deref().unwrap_or(&[])
    }

    /// Shallow O(1) clone of this retained `AliasPoint` with remapped op index
    /// and `source_point`, sharing immutable `images`, `materials`, `writers`,
    /// and cloning any worker-built `Preselected`.
    pub(super) fn clone_reindexed(&self, index: usize, source_point: usize) -> Self {
        let preselected = self.preselected.lock().ok().and_then(|guard| guard.clone());
        Self {
            index,
            source_point,
            raw_writers: OnceLock::new(),
            selection: self.selection,
            images: self.images.clone(),
            materials: self.materials.clone(),
            writers: self.writers.clone(),
            selector_writers: OnceLock::new(),
            raw_buckets: self.raw_buckets,
            raw_pools: self.raw_pools.clone(),
            raw_chunks: self.raw_chunks.clone(),
            raw_pools_complete: self.raw_pools_complete,
            has_raw_writes: self.has_raw_writes,
            raw_envelope: self.raw_envelope.clone(),
            clean_accepted_gen: AtomicU64::new(self.clean_accepted_gen.load(Ordering::Relaxed)),
            preselected: std::sync::Mutex::new(preselected),
        }
    }

    pub(in crate::graphics::guest_memory) fn touches(&self, surfaces: &HashSet<u64>) -> bool {
        self.images.iter().any(|effect| effect.touches(surfaces))
            || self
                .materials()
                .iter()
                .flat_map(|m| m.effects.iter())
                .any(|effect| effect.touches(surfaces))
    }

    fn image_writers(&self) -> &ImageWriters {
        self.selector_writers.get_or_init(|| {
            let mut writers = Vec::new();
            self.visit_groups(None, |group| writers.extend(group.writes()));
            ImageWriters::new(writers.into_iter())
        })
    }

    pub(super) fn preselect(
        &self,
        pools: GeometryPools<'_>,
        images: &super::super::Registry,
        program: &nvn::Program,
        all_points: &AliasPoints,
        image_epoch: u64,
    ) {
        if !self.selection {
            return;
        }
        let physical = &program.access_points()[self.source_point].physical;
        let empty_words = Words::default();
        let mut loan = WordLoan::new(None, None);
        let mut recorded_words: smallvec::SmallVec<[(u64, u32); 8]> = smallvec::SmallVec::new();
        let mut recorded_strided: smallvec::SmallVec<[(u64, u32, u64); 2]> =
            smallvec::SmallVec::new();
        let whole_program_safe = std::cell::Cell::new(true);
        let mut all_ok = true;
        let mut selected: Vec<Option<Vec<usize>>> = Vec::with_capacity(self.materials().len());
        {
            let point_raw = self
                .raw_writers
                .get_or_init(|| RawWriters::new(physical.potential_writers()));
            let point_images = self.image_writers();
            let blocked = |start: u64, end: u64| {
                point_raw.blocks_range(start, end) || point_images.blocks_range(start, end)
            };
            let ok = self.selected_into(
                blocked,
                |input| {
                    let end = input.physical.checked_add(4)?;
                    if whole_program_safe.get()
                        && (program.writes_raw(input.physical, end)
                            || all_points.image_writers().blocks_range(input.physical, end))
                    {
                        whole_program_safe.set(false);
                    }
                    if let Some(&(_, w)) =
                        recorded_words.iter().find(|&&(a, _)| a == input.physical)
                    {
                        return Some(w);
                    }
                    let (word, _) = empty_words
                        .read_checked(&empty_words, &mut loan, input.physical)
                        .ok()?;
                    recorded_words.push((input.physical, word));
                    Some(word)
                },
                |phys, step, count, key_range, accept| {
                    if count == 0 {
                        return true;
                    }
                    let Some(end) = (count - 1)
                        .checked_mul(u64::from(step))
                        .and_then(|span| phys.checked_add(span))
                        .and_then(|v| v.checked_add(4))
                    else {
                        return false;
                    };
                    if whole_program_safe.get()
                        && (program.writes_raw(phys, end)
                            || all_points.image_writers().blocks_range(phys, end))
                    {
                        whole_program_safe.set(false);
                    }
                    let visited = match (key_range, accept) {
                        (Some((lo, hi, mask)), Some(accept)) => {
                            let mut filtered_accept = move |word: u32| {
                                let masked = word & mask;
                                if masked >= lo && masked <= hi {
                                    accept(word);
                                }
                            };
                            empty_words.visit_direct_strided(
                                &empty_words,
                                phys,
                                step,
                                count,
                                Some(&mut filtered_accept),
                            )
                        }
                        (_, accept) => empty_words.visit_direct_strided(
                            &empty_words,
                            phys,
                            step,
                            count,
                            accept,
                        ),
                    };
                    if !visited {
                        return false;
                    }
                    if !recorded_strided.contains(&(phys, step, count)) {
                        recorded_strided.push((phys, step, count));
                    }
                    true
                },
                None,
                &mut selected,
            );
            if !ok {
                return;
            }
        }
        // Only cache preselection when every material with a qualifier resolved cleanly
        // (or has no ordered realization needed). Run all selection and material resolution
        // completely lock-free; acquire `images.try_entries()` only if an ordered material
        // actually requires `effect_only`, aborting without blocking if contended.
        let mut bindings = Vec::new();
        let mut ordered_slots = Vec::new();
        let mut mappings = Vec::new();
        let mut missing_surfaces = Vec::new();
        let mut groups = Vec::with_capacity(selected.len());
        let mut entries_guard: Option<std::sync::MutexGuard<'_, Entries>> = None;
        for (mat_idx, (group, chosen)) in self.materials().iter().zip(selected).enumerate() {
            if group.qualifier.is_some() && chosen.is_none() {
                all_ok = false;
                break;
            }
            if group.material.ordered_count() != 0 {
                let Ok(Some(binding)) = group.material.resolve_ready(chosen.as_deref()) else {
                    all_ok = false;
                    break;
                };
                ordered_slots.push((mat_idx, chosen.map(Vec::into_boxed_slice)));
                let surfaces = binding.selected_surfaces();
                let writers_only = binding.material().ordered_count() != 0;
                let mut matched = Vec::new();
                let mut filtered = false;
                if surfaces.as_deref() == Some(&[]) {
                    filtered = true;
                } else {
                    for source_effect in binding.material().texture_effects() {
                        if let Some(sids) = surfaces.as_deref() {
                            let Some(first) = source_effect.accesses().first() else {
                                continue;
                            };
                            if sids.binary_search(&first.surface.identity()).is_err() {
                                continue;
                            }
                            filtered = true;
                        }
                        let rows = nvn::TextureEffectRows::from(source_effect);
                        let entries = match entries_guard.as_mut() {
                            Some(guard) => guard,
                            None => match images.try_entries() {
                                Some(guard) => entries_guard.insert(guard),
                                None => {
                                    all_ok = false;
                                    break;
                                }
                            },
                        };
                        let Ok(product) = entries.effect_rows(pools, rows, writers_only) else {
                            all_ok = false;
                            break;
                        };
                        mappings.push(product.mapping);
                        if !product.missing_surfaces.is_empty() {
                            missing_surfaces.extend_from_slice(&product.missing_surfaces);
                        }
                        if product.effect.len() != 0 {
                            matched.push(product.effect);
                        }
                    }
                }
                if !all_ok {
                    break;
                }
                let replacement = rows::material(matched);
                let read_cache = material::MaterialReadCache::for_effects(&replacement);
                groups.push(Operands::Ordered {
                    replacement,
                    read_cache,
                    surfaces: (!filtered).then_some(surfaces).flatten(),
                });
                bindings.push(binding);
            } else {
                let surfaces = chosen.map(|slots| {
                    let mut ids: Vec<_> = slots
                        .into_iter()
                        .filter_map(|slot| group.material.texture_identity(slot))
                        .collect();
                    ids.sort_unstable();
                    ids.dedup();
                    ids
                });
                groups.push(Operands::Existing(surfaces));
            }
        }
        drop(entries_guard);
        if !all_ok {
            return;
        }
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        if let Ok(mut slot) = self.preselected.lock() {
            *slot = Some(Preselected {
                data: Arc::new(PreselectedData {
                    words: recorded_words,
                    strided: recorded_strided,
                    whole_program_safe: whole_program_safe.get(),
                    mapping_revision: AtomicU64::new(pools.revision),
                    image_epoch: AtomicU64::new(image_epoch),
                    mapping: MappingProof::join(mappings),
                    missing_surfaces: missing_surfaces.into_boxed_slice(),
                    groups: groups.into(),
                    ordered_slots: (!ordered_slots.is_empty()).then(|| Arc::from(ordered_slots)),
                }),
                bindings,
            });
        }
    }

    pub(super) fn selected_into(
        &self,
        blocked: impl Fn(u64, u64) -> bool,
        mut read: impl FnMut(nvn::TextureInput) -> Option<u32>,
        mut strided: impl FnMut(
            u64,
            u32,
            u64,
            Option<(u32, u32, u32)>,
            Option<&mut dyn FnMut(u32)>,
        ) -> bool,
        diag: Option<&mut diag::BridgeDiag>,
        out: &mut Vec<Option<Vec<usize>>>,
    ) -> bool {
        out.clear();
        if !self.selection {
            if let Some(diag) = diag
                && !self.materials().is_empty()
            {
                diag.select_miss.no_selection_materials += self.materials().len();
                for group in self.materials() {
                    let group_len: usize = group.effects.iter().map(|e| e.len()).sum();
                    diag.record_miss_sample(
                        self.index,
                        "no_sel",
                        group_len,
                        group.material.ordered_count(),
                    );
                }
            }
            return false;
        }
        struct Reader<'a, B, R, S> {
            blocked: &'a B,
            read: &'a mut R,
            strided: &'a mut S,
            fail: Option<&'a mut Option<diag::SelectMiss>>,
        }
        impl<B, R, S> nvn::TextureWordReader for Reader<'_, B, R, S>
        where
            B: Fn(u64, u64) -> bool,
            R: FnMut(nvn::TextureInput) -> Option<u32>,
            S: FnMut(u64, u32, u64, Option<(u32, u32, u32)>, Option<&mut dyn FnMut(u32)>) -> bool,
        {
            fn read_word(&mut self, input: nvn::TextureInput) -> Option<u32> {
                let is_blocked = input
                    .physical
                    .checked_add(4)
                    .is_none_or(|end| (self.blocked)(input.physical, end));
                if is_blocked {
                    if let Some(fail) = self.fail.as_deref_mut() {
                        fail.get_or_insert(diag::SelectMiss::Blocked);
                    }
                    None
                } else {
                    match (self.read)(input) {
                        Some(word) => Some(word),
                        None => {
                            if let Some(fail) = self.fail.as_deref_mut() {
                                fail.get_or_insert(diag::SelectMiss::WordMiss);
                            }
                            None
                        }
                    }
                }
            }

            fn visit_strided(
                &mut self,
                physical: u64,
                step: u32,
                count: u64,
                key_range: Option<(u32, u32, u32)>,
                accept: Option<&mut dyn FnMut(u32)>,
            ) -> bool {
                if count == 0 {
                    return true;
                }
                let Some(end) = (count - 1)
                    .checked_mul(u64::from(step))
                    .and_then(|span| physical.checked_add(span))
                    .and_then(|v| v.checked_add(4))
                else {
                    return false;
                };
                if (self.blocked)(physical, end) {
                    return false;
                }
                (self.strided)(physical, step, count, key_range, accept)
            }
        }
        out.reserve(self.materials().len());
        if let Some(diag) = diag {
            for group in self.materials() {
                let group_len: usize = group.effects.iter().map(|e| e.len()).sum();
                let Some(qualifier) = group.qualifier.as_ref() else {
                    diag.unqualified_groups += 1;
                    diag.record_select_miss(diag::SelectMiss::QualifierNone);
                    diag.record_miss_sample(
                        self.index,
                        "q_none",
                        group_len,
                        group.material.ordered_count(),
                    );
                    out.push(None);
                    continue;
                };
                let mut fail = None;
                let mut reader = Reader {
                    blocked: &blocked,
                    read: &mut read,
                    strided: &mut strided,
                    fail: Some(&mut fail),
                };
                let chosen = qualifier.select(&mut reader);
                match &chosen {
                    Some(slots) => {
                        if slots.is_empty() {
                            diag.select_miss.empty_selected += 1;
                        }
                    }
                    None => {
                        let reason = fail.unwrap_or(diag::SelectMiss::TranslateFail);
                        diag.unqualified_groups += 1;
                        diag.record_select_miss(reason);
                        let tag = match reason {
                            diag::SelectMiss::QualifierNone => "q_none",
                            diag::SelectMiss::WordMiss => "word",
                            diag::SelectMiss::Blocked => "blocked",
                            diag::SelectMiss::TranslateFail => "xlat",
                        };
                        diag.record_miss_sample(
                            self.index,
                            tag,
                            group_len,
                            group.material.ordered_count(),
                        );
                    }
                }
                out.push(chosen);
            }
            return true;
        }
        for group in self.materials() {
            let chosen = group.qualifier.as_ref().and_then(|qualifier| {
                // A second invocation of this command could write the selector
                // before the first invocation reads it. A pre-op value is not a
                // proof in that case, even if the raw producer is known.
                let mut reader = Reader {
                    blocked: &blocked,
                    read: &mut read,
                    strided: &mut strided,
                    fail: None,
                };
                qualifier.select(&mut reader)
            });
            out.push(chosen);
        }
        true
    }

    pub(super) fn selected(
        &self,
        blocked: impl Fn(u64, u64) -> bool,
        read: impl FnMut(nvn::TextureInput) -> Option<u32>,
        strided: impl FnMut(u64, u32, u64, Option<(u32, u32, u32)>, Option<&mut dyn FnMut(u32)>) -> bool,
        diag: Option<&mut diag::BridgeDiag>,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        let mut out = Vec::new();
        self.selected_into(blocked, read, strided, diag, &mut out)
            .then_some(out)
    }

    pub(super) fn visit_groups<'a>(
        &'a self,
        selected: Option<&'a Prepared>,
        mut visit: impl FnMut(Group<'a>),
    ) {
        self.visit_effect_arcs(selected.map(|p| p.groups.as_ref()), |effect| {
            visit(Group::new(effect));
        });
    }

    /// Fast group visitor for `Cut::operation_with`: skips an entire immutable
    /// read-only material in 2 atomic loads when its shared `MaterialReadCache`
    /// already proved every effect `group_ready` at `(owner, epoch)`.
    pub(super) fn visit_groups_cached<'a>(
        &'a self,
        selected: Option<&'a Prepared>,
        replicas: &replicas::Replicas,
        mut visit: impl FnMut(Group<'a>) -> bool,
    ) {
        let owner = replicas.owner_identity();
        let epoch = replicas.damage_epoch();
        let selected_groups = selected.map(|p| p.groups.as_ref());
        for (index, group) in self.materials().iter().enumerate() {
            let (effects, surfaces, read_cache) = match selected_groups.map(|g| &g[index]) {
                Some(Operands::Ordered {
                    replacement,
                    read_cache,
                    surfaces,
                }) => (
                    replacement.as_ref(),
                    surfaces.as_deref(),
                    surfaces
                        .is_none()
                        .then_some(read_cache.as_deref())
                        .flatten(),
                ),
                Some(Operands::Existing(surfaces)) => (
                    group.effects.as_ref(),
                    surfaces.as_deref(),
                    surfaces
                        .is_none()
                        .then_some(group.read_cache.as_deref())
                        .flatten(),
                ),
                None => (group.effects.as_ref(), None, group.read_cache.as_deref()),
            };
            if let Some(rc) = read_cache
                && owner != 0
                && rc.owner.load(Ordering::Relaxed) == owner
                && rc.epoch.load(Ordering::Relaxed) == epoch
            {
                continue;
            }
            let mut all_ready = true;
            rows::visit_selected_arcs(effects, surfaces, |effect| {
                all_ready &= visit(Group::new(effect));
            });
            if all_ready
                && owner != 0
                && let Some(rc) = read_cache
            {
                rc.owner.store(owner, Ordering::Relaxed);
                rc.epoch.store(epoch, Ordering::Relaxed);
            }
        }
        if let Some(effect) = &self.images {
            let _ = visit(Group::new(effect));
        }
    }

    pub(super) fn visit_effect_arcs<'a>(
        &'a self,
        selected_groups: Option<&'a [Operands]>,
        mut visit: impl FnMut(&'a Arc<Effect>),
    ) {
        for (index, group) in self.materials().iter().enumerate() {
            let (effects, surfaces) = match selected_groups.map(|g| &g[index]) {
                Some(Operands::Ordered {
                    replacement,
                    surfaces,
                    ..
                }) => (replacement.as_ref(), surfaces.as_deref()),
                Some(Operands::Existing(surfaces)) => (group.effects.as_ref(), surfaces.as_deref()),
                None => (group.effects.as_ref(), None),
            };
            rows::visit_selected_arcs(effects, surfaces, &mut visit);
        }
        if let Some(effect) = &self.images {
            visit(effect);
        }
    }

    /// Borrow/resolve a previously validated `Preselected` without repeating
    /// word checks (caller already validated `ProgramRawSummary`'s deduplicated
    /// selector words and strided ranges across the whole chunk).
    pub(super) fn take_preselected_prepared(&self, images: &LinkImages<'_>) -> Option<Prepared> {
        let mut guard = self.preselected.lock().ok()?;
        let pre = guard.as_mut()?;
        if !pre.requalify(images) {
            *guard = None;
            return None;
        }
        let bindings = pre.take_or_resolve_bindings(self.materials())?;
        Some(Prepared {
            groups: pre.groups.clone(),
            bindings,
        })
    }

    pub(super) fn take_preselected_bindings(
        &self,
        images: &LinkImages<'_>,
    ) -> Option<Vec<nvn::MaterialBinding>> {
        let mut guard = self.preselected.lock().ok()?;
        let pre = guard.as_mut()?;
        if !pre.requalify(images) {
            *guard = None;
            return None;
        }
        pre.take_or_resolve_bindings(self.materials())
    }
}

impl Cut<'_> {
    pub(super) fn project_words<'p>(
        &self,
        points: impl Iterator<Item = &'p AliasPoint>,
        loan: &mut WordLoan<'_>,
        cache: &mut WordCache,
    ) {
        if !loan.start_projection() {
            return;
        }
        // Candidate dependency chains use the starting plane, not future
        // bytes. Carry only proved source fragments, then evaluate the
        // actual selector again against the ordered plane after each writer.
        let _trace =
            platform::frame_trace::Span::begin("nvn_project_queued_words", format_args!(""));
        struct ProjectReader<'a, 'l> {
            accepted: &'a crate::graphics::guest_memory::raw_words::Words,
            pending: &'a crate::graphics::guest_memory::raw_words::Words,
            loan: &'a mut WordLoan<'l>,
            cache: &'a mut WordCache,
        }
        impl nvn::TextureWordReader for ProjectReader<'_, '_> {
            fn read_word(&mut self, input: nvn::TextureInput) -> Option<u32> {
                if let Some(word) = self.cache.get(input.physical) {
                    return Some(word);
                }
                let word = self
                    .accepted
                    .read_checked(self.pending, self.loan, input.physical)
                    .ok()
                    .map(|(word, _)| word)?;
                self.cache.insert(input.physical, word);
                Some(word)
            }

            fn visit_strided(
                &mut self,
                physical: u64,
                step: u32,
                count: u64,
                _key_range: Option<(u32, u32, u32)>,
                accept: Option<&mut dyn FnMut(u32)>,
            ) -> bool {
                self.accepted
                    .visit_direct_strided(self.pending, physical, step, count, accept)
            }
        }
        let mut reader = ProjectReader {
            accepted: &self.accepted.words,
            pending: &self.state.pending.words,
            loan,
            cache,
        };
        for qualifier in points.flat_map(|point| {
            point
                .materials()
                .iter()
                .filter_map(|group| group.qualifier.as_ref())
        }) {
            if reader.loan.projection_exhausted() {
                break;
            }
            qualifier.project(&mut reader);
        }
        loan.finish_projection();
    }

    #[inline]
    pub(super) fn has_valid_preselected(
        &self,
        point: &AliasPoint,
        images: &LinkImages<'_>,
    ) -> bool {
        if !point.selection {
            return true;
        }
        let Ok(guard) = point.preselected.lock() else {
            return false;
        };
        let Some(pre) = guard.as_ref() else {
            return false;
        };
        pre.requalify(images)
    }

    /// Validate a whole-chunk `ProgramRawSummary`'s deduplicated preselected
    /// epochs, strided ranges, and selector words in one pass.
    pub(super) fn validate_summary_preselected(
        &self,
        summary: &points::ProgramRawSummary,
        images: &LinkImages<'_>,
        loan: &mut WordLoan<'_>,
    ) -> bool {
        let rev = images.pools.descriptor_map_revision();
        let epoch = images.registry.install_epoch();
        let prev_rev = summary.preselected_mapping_revision.load(Ordering::Relaxed);
        let prev_epoch = summary.preselected_image_epoch.load(Ordering::Relaxed);
        if prev_rev != rev || prev_epoch != epoch {
            if prev_epoch != epoch
                && !summary.preselected_missing_surfaces.is_empty()
                && images.registry.any_installed_since(
                    prev_epoch,
                    epoch,
                    &summary.preselected_missing_surfaces,
                )
            {
                return false;
            }
            if !summary.preselected_mapping.current() {
                return false;
            }
            if prev_rev != rev {
                summary
                    .preselected_mapping_revision
                    .store(rev, Ordering::Relaxed);
            }
            if prev_epoch != epoch {
                summary
                    .preselected_image_epoch
                    .store(epoch, Ordering::Relaxed);
            }
        }
        let accepted_words = &self.accepted.words;
        let pending_words = &self.state.pending.words;
        accepted_words.verify_words_and_strided(
            pending_words,
            loan,
            &summary.preselected_strided,
            &summary.preselected_words,
        )
    }

    pub(super) fn try_take_preselected(
        &mut self,
        point: &AliasPoint,
        images: &LinkImages<'_>,
        loan: &mut WordLoan<'_>,
        cache: &mut WordCache,
        require_whole_program: bool,
    ) -> Option<Prepared> {
        if !point.selection {
            return None;
        }
        let mut guard = point.preselected.lock().ok()?;
        let pre = guard.as_mut()?;
        if require_whole_program && !pre.whole_program_safe {
            return None;
        }
        if !pre.requalify(images) {
            *guard = None;
            return None;
        }
        let accepted_words = &self.accepted.words;
        let pending_words = &self.state.pending.words;
        for &(phys, step, count) in &pre.strided {
            if !accepted_words.visit_direct_strided(pending_words, phys, step, count, None) {
                return None;
            }
        }
        for &(bda, expected) in &pre.words {
            let actual = if let Some(word) = cache.get(bda) {
                word
            } else {
                let (word, _) = accepted_words.read_checked(pending_words, loan, bda).ok()?;
                cache.insert(bda, word);
                word
            };
            if actual != expected {
                return None;
            }
        }
        let bindings = pre.take_or_resolve_bindings(point.materials())?;
        Some(Prepared {
            groups: pre.groups.clone(),
            bindings,
        })
    }

    pub(super) fn select_into(
        &mut self,
        point: &AliasPoint,
        physical: &nvn::PhysicalAccesses,
        loan: &mut WordLoan<'_>,
        cache: &mut WordCache,
        strided_cache: &mut StridedCache,
        out: &mut Vec<Option<Vec<usize>>>,
    ) -> bool {
        let accepted_words = &self.accepted.words;
        let pending_words = &self.state.pending.words;
        let diag = diag::active().then_some(&mut self.state.diag);
        point.selected_into(
            |start, end| {
                point
                    .raw_writers
                    .get_or_init(|| RawWriters::new(physical.potential_writers()))
                    .blocks_range(start, end)
                    || point.image_writers().blocks_range(start, end)
            },
            |input| {
                if let Some(word) = cache.get(input.physical) {
                    return Some(word);
                }
                let word = accepted_words
                    .read_checked(pending_words, loan, input.physical)
                    .ok()
                    .map(|(word, _)| word)?;
                cache.insert(input.physical, word);
                Some(word)
            },
            |physical, step, count, key_range, accept| {
                visit_strided_cached(
                    accepted_words,
                    pending_words,
                    strided_cache,
                    physical,
                    step,
                    count,
                    key_range,
                    accept,
                )
            },
            diag,
            out,
        )
    }

    pub(super) fn select_blocked(
        &mut self,
        point: &AliasPoint,
        loan: &mut WordLoan<'_>,
        blocked: impl Fn(u64, u64) -> bool,
        cache: &mut WordCache,
        strided_cache: &mut StridedCache,
    ) -> Option<Vec<Option<Vec<usize>>>> {
        let accepted_words = &self.accepted.words;
        let pending_words = &self.state.pending.words;
        let diag = diag::active().then_some(&mut self.state.diag);
        point.selected(
            blocked,
            |input| {
                if let Some(word) = cache.get(input.physical) {
                    return Some(word);
                }
                let word = accepted_words
                    .read_checked(pending_words, loan, input.physical)
                    .ok()
                    .map(|(word, _)| word)?;
                cache.insert(input.physical, word);
                Some(word)
            },
            |physical, step, count, key_range, accept| {
                visit_strided_cached(
                    accepted_words,
                    pending_words,
                    strided_cache,
                    physical,
                    step,
                    count,
                    key_range,
                    accept,
                )
            },
            diag,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_strided_cached(
    accepted_words: &crate::graphics::guest_memory::raw_words::Words,
    pending_words: &crate::graphics::guest_memory::raw_words::Words,
    strided_cache: &mut StridedCache,
    physical: u64,
    step: u32,
    count: u64,
    key_range: Option<(u32, u32, u32)>,
    accept: Option<&mut dyn FnMut(u32)>,
) -> bool {
    match (key_range, accept) {
        (Some((lo, hi, mask)), Some(accept)) => {
            let key = (physical, step, count, lo, hi, mask);
            if let Some(cached) = strided_cache.map.get(&key) {
                for &word in cached {
                    accept(word);
                }
                return true;
            }
            let mut filtered = smallvec::SmallVec::<[u32; 32]>::new();
            let mut collect = |word: u32| {
                let masked = word & mask;
                if masked >= lo && masked <= hi {
                    filtered.push(word);
                }
            };
            if !accepted_words.visit_direct_strided(
                pending_words,
                physical,
                step,
                count,
                Some(&mut collect),
            ) {
                return false;
            }
            for &word in &filtered {
                accept(word);
            }
            let (span_start, span_end) = StridedCache::span(physical, step, count);
            strided_cache.min = strided_cache.min.min(span_start);
            strided_cache.max = strided_cache.max.max(span_end);
            strided_cache.map.insert(key, filtered);
            true
        }
        (_, accept) => {
            accepted_words.visit_direct_strided(pending_words, physical, step, count, accept)
        }
    }
}
