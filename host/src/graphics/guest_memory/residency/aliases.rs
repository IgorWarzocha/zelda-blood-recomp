//! Resolve only mismatched live backing bytes in the native command order.
use super::{alias_geometry::AliasGeometry, intervals::Intervals, *};
use crate::graphics::guest_memory::raw_words::{SeedRange, WordLoan, Words};
mod copies;
use copies::{Copies, SealedCopies};
mod operation;
mod planes;
pub(super) use planes::ImageChunkMap;
mod points;
use planes::Planes;
pub(in crate::graphics::guest_memory) use points::AliasPoints;
mod observation;
mod publication;
pub(in crate::graphics::guest_memory) use observation::{HostReleases, HostVisible};
mod prefix;
mod replicas;
mod rows;

const EFFECT_METADATA_LIMIT: usize = 64 * 1024 * 1024;
const EFFECT_PRUNE_MIN_INTERVAL: u64 = 4096;

#[derive(Clone)]
struct EffectRows {
    effect: Arc<rows::Effect>,
    mapping: MappingProof,
    missing: bool,
    missing_writer: bool,
    missing_surfaces: Arc<[u64]>,
}

struct ResolvedEffect {
    source: Weak<dyn Send + Sync>,
    product: EffectRows,
    map: Option<u64>,
    missing_at: Option<u64>,
    checked_owner: u64,
    charge: usize,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory::residency) struct EffectCache {
    entries: platform::fast_hash::FastHashMap<usize, ResolvedEffect>,
    bytes: usize,
    builds: u64,
    last_prune_builds: u64,
}

impl EffectCache {
    fn maybe_prune(&mut self) {
        if self.builds.wrapping_sub(self.last_prune_builds) < EFFECT_PRUNE_MIN_INTERVAL {
            return;
        }
        self.last_prune_builds = self.builds;
        let mut reclaimed = 0;
        let dead: Vec<ResolvedEffect> = self
            .entries
            .extract_if(|_, known| {
                let expired = known.source.strong_count() == 0;
                if expired {
                    reclaimed += known.charge;
                }
                expired
            })
            .map(|(_, known)| known)
            .collect();
        self.bytes -= reclaimed;
        if !dead.is_empty() {
            crate::graphics::guest_commands::offload_drop(dead);
        }
    }
}

impl Entries {
    pub(in crate::graphics::guest_memory) fn retire_alias_effects(
        &mut self,
        surfaces: &std::collections::HashSet<u64>,
    ) {
        if surfaces.is_empty() {
            return;
        }
        for id in surfaces {
            if let Some(owner) = self.owners.get(id) {
                owner.mapping.retire();
            }
        }
        let effects = &mut self.effects;
        let mut reclaimed = 0;
        let dead_effects: Vec<ResolvedEffect> = effects
            .entries
            .extract_if(|_, known| {
                if known.product.effect.touches(surfaces) {
                    reclaimed += known.charge;
                    true
                } else {
                    false
                }
            })
            .map(|(_, known)| known)
            .collect();
        effects.bytes -= reclaimed;
        if !dead_effects.is_empty() {
            crate::graphics::guest_commands::offload_drop(dead_effects);
        }
        self.installs = self.installs.wrapping_add(1);
        self.recent_installs.record(self.installs, 0);
        self.published_epoch.store(self.installs, Ordering::Release);
    }

    fn effect_rows(
        &mut self,
        pools: GeometryPools<'_>,
        source: nvn::TextureEffectRows<'_>,
    ) -> Result<EffectRows, BootFault> {
        use std::mem::size_of;
        let key = source.identity();
        if let Some(known) = self.effects.entries.get_mut(&key)
            && known
                .map
                .is_none_or(|r| r == pools.revision || known.product.mapping.current())
            && (known.missing_at.is_none_or(|n| n == self.installs)
                || !known
                    .product
                    .missing_surfaces
                    .iter()
                    .any(|sid| self.owners.contains_key(sid)))
            && (known.checked_owner == self.installs || known.product.mapping.current())
        {
            known.checked_owner = self.installs;
            known.map = known.map.map(|_| pools.revision);
            if known.missing_at.is_some() {
                known.missing_at = Some(self.installs);
            }
            return Ok(known.product.clone());
        }
        if let Some(old) = self.effects.entries.remove(&key) {
            self.effects.bytes -= old.charge;
        }
        if self.effects.builds.is_multiple_of(16384)
            && self.effects.bytes > EFFECT_METADATA_LIMIT / 2
        {
            self.effects.maybe_prune();
        }
        let mut accesses = Vec::new();
        let mut cpu_inputs: Vec<rows::CpuInput> = Vec::new();
        let mut mappings = Vec::new();
        let mut mapped = false;
        let mut missing = false;
        let mut missing_writer = false;
        let mut missing_surfaces = Vec::new();
        for access in source.iter() {
            let first = accesses.len();
            match self.collect_existing(pools.index, access, &mut accesses)? {
                Some((virtual_owner, mapping)) => {
                    mapped |= virtual_owner;
                    mappings.push(mapping);
                    if let Some(read) = accesses.get(first).filter(|a| a.read)
                        && let Some(input) = &self.owners[&read.image.surface.identity()].linear
                        && !cpu_inputs.iter().any(|r| Arc::ptr_eq(&r.input, input))
                    {
                        let start = read.image.geometry.backing.address();
                        cpu_inputs.push(rows::CpuInput {
                            surface: read.image.surface.clone(),
                            input: input.clone(),
                            physical: start..start + read.image.geometry.backing.size(),
                        });
                    }
                }
                None => {
                    missing = true;
                    missing_writer |= access.write;
                    missing_surfaces.push(access.surface.identity());
                }
            }
        }
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        let mapping = MappingProof::join(mappings);
        let mut effect = rows::Effect::new(accesses);
        effect.cpu_inputs = cpu_inputs.into_boxed_slice();
        let effect = Arc::new(effect);
        let charge = size_of::<(usize, ResolvedEffect)>()
            + 3 * size_of::<usize>()
            + effect.bytes()
            + mapping.composition_bytes()
            + missing_surfaces.len() * size_of::<u64>();
        let product = EffectRows {
            effect,
            mapping,
            missing,
            missing_writer,
            missing_surfaces: missing_surfaces.into(),
        };
        let effects = &mut self.effects;
        effects.builds += 1;
        if charge > EFFECT_METADATA_LIMIT.saturating_sub(effects.bytes) {
            effects.maybe_prune();
        }
        if charge <= EFFECT_METADATA_LIMIT.saturating_sub(effects.bytes) {
            effects.bytes += charge;
            effects.entries.insert(
                key,
                ResolvedEffect {
                    source: source.downgrade(),
                    product: product.clone(),
                    map: mapped.then(|| pools.revision),
                    missing_at: missing.then_some(self.installs),
                    checked_owner: self.installs,
                    charge,
                },
            );
        }
        Ok(product)
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct LinkImagesCache;

pub(in crate::graphics::guest_memory) struct LinkImages<'a> {
    pub(super) registry: &'a super::Registry,
    pub(super) pools: &'a Pools,
}

impl<'a> LinkImages<'a> {
    pub(in crate::graphics::guest_memory) fn new(
        registry: &'a super::Registry,
        pools: &'a Pools,
    ) -> Self {
        Self { registry, pools }
    }

    pub(in crate::graphics::guest_memory) fn with_cache(
        registry: &'a super::Registry,
        pools: &'a Pools,
        _cache: &'a mut LinkImagesCache,
    ) -> Self {
        Self { registry, pools }
    }
}

pub(in crate::graphics::guest_memory) struct AliasPoint {
    index: usize,
    source_point: usize,
    images: Option<Arc<rows::Effect>>,
    writers: Option<replicas::WriterProof>,
    raw_buckets: [u64; 4],
    raw_pools: planes::PoolSet,
    raw_chunks: planes::ImageChunkMap,
    raw_pools_complete: bool,
    has_raw_writes: bool,
    raw_envelope: Option<Range<u64>>,
    clean_accepted_gen: AtomicU64,
}

impl AliasPoint {
    pub(super) fn clone_reindexed(&self, new_index: usize, new_source_point: usize) -> Self {
        Self {
            index: new_index,
            source_point: new_source_point,
            images: self.images.clone(),
            writers: self.writers.clone(),
            raw_buckets: self.raw_buckets,
            raw_pools: self.raw_pools.clone(),
            raw_chunks: self.raw_chunks.clone(),
            raw_pools_complete: self.raw_pools_complete,
            has_raw_writes: self.has_raw_writes,
            raw_envelope: self.raw_envelope.clone(),
            clean_accepted_gen: AtomicU64::new(self.clean_accepted_gen.load(Ordering::Relaxed)),
        }
    }

    pub(in crate::graphics::guest_memory) fn touches(
        &self,
        surfaces: &std::collections::HashSet<u64>,
    ) -> bool {
        self.images
            .as_ref()
            .is_some_and(|effect| effect.touches(surfaces))
    }

    fn visit_groups<'a>(&'a self, mut visit: impl FnMut(rows::Group<'a>)) {
        if let Some(effect) = &self.images {
            visit(rows::Group::new(effect));
        }
    }

    fn writes_geometry(&self, surface_id: u64, geometry: &Arc<AliasGeometry>) -> bool {
        let Some(effect) = &self.images else {
            return false;
        };
        rows::Group::new(effect).writes().any(|access| {
            access.image.surface.identity() == surface_id
                && Arc::ptr_eq(&access.image.geometry, geometry)
        })
    }
}
mod diag {
    //! Opt-in bridge diagnostic gated strictly behind `ZELDA_LOG_ALIAS_BRIDGES=1`.
    //! Zero overhead when unset.
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    static ENABLED: OnceLock<bool> = OnceLock::new();
    static LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
    const MAX_LOGS: usize = 12;
    const MIN_BRIDGES: usize = 80;

    #[inline]
    pub(super) fn active() -> bool {
        let enabled = *ENABLED
            .get_or_init(|| std::env::var_os("ZELDA_LOG_ALIAS_BRIDGES").is_some_and(|v| v == "1"));
        enabled && LOG_COUNT.load(Ordering::Relaxed) < MAX_LOGS
    }

    #[derive(Clone, Copy)]
    pub(super) enum DirectReject {
        Format,
        Addr,
        Layout,
        Kind,
        Aspect,
        NotImage,
        Coverage,
        Other,
    }

    #[derive(Default)]
    pub(super) struct DirectRejects {
        pub format: usize,
        pub addr: usize,
        pub layout: usize,
        pub kind: usize,
        pub aspect: usize,
        pub not_image: usize,
        pub coverage: usize,
        pub other: usize,
    }

    #[derive(Default)]
    pub(super) struct SelectMisses {
        pub qualifier_none: usize,
        pub not_matched: usize,
        pub word_miss: usize,
        pub blocked: usize,
        pub translate_fail: usize,
        pub empty_selected: usize,
        pub no_selection_materials: usize,
    }

    #[derive(Default)]
    pub(super) struct BridgeDiag {
        pub unqualified_groups: usize,
        pub select_miss: SelectMisses,
        pub to_raw: usize,
        pub to_image: usize,
        pub direct: usize,
        pub demand_first: usize,
        pub demand_full: usize,
        pub demand_partial: usize,
        pub direct_reject: DirectRejects,
        pub formats: Vec<(nvn::abi::Format, usize)>,
        pub miss_samples: Vec<(usize, &'static str, usize, usize, usize)>,
        pub op_bridges: Vec<(usize, bool, usize, usize, Option<nvn::abi::Format>, usize)>,
        pub direct_reject_pairs: Vec<(
            Option<nvn::abi::Format>,
            Option<nvn::abi::Format>,
            &'static str,
            usize,
        )>,
    }

    impl BridgeDiag {
        pub(super) fn record_op_bridge(
            &mut self,
            op_index: usize,
            has_selection: bool,
            materials_len: usize,
            group_len: usize,
            fmt: Option<nvn::abi::Format>,
        ) {
            if let Some(entry) = self.op_bridges.iter_mut().find(|(op, sel, ml, gl, f, _)| {
                *op == op_index
                    && *sel == has_selection
                    && *ml == materials_len
                    && *gl == group_len
                    && *f == fmt
            }) {
                entry.5 += 1;
            } else if self.op_bridges.len() < 12 {
                self.op_bridges
                    .push((op_index, has_selection, materials_len, group_len, fmt, 1));
            }
        }

        pub(super) fn record_direct_reject_pair(
            &mut self,
            src_fmt: Option<nvn::abi::Format>,
            dst_fmt: Option<nvn::abi::Format>,
            reason: DirectReject,
        ) {
            let tag = match reason {
                DirectReject::Format => "format",
                DirectReject::Addr => "addr",
                DirectReject::Layout => "layout",
                DirectReject::Kind => "kind",
                DirectReject::Aspect => "aspect",
                DirectReject::NotImage => "not_image",
                DirectReject::Coverage => "coverage",
                DirectReject::Other => "other",
            };
            if let Some(entry) = self
                .direct_reject_pairs
                .iter_mut()
                .find(|(sf, df, r, _)| *sf == src_fmt && *df == dst_fmt && *r == tag)
            {
                entry.3 += 1;
            } else if self.direct_reject_pairs.len() < 12 {
                self.direct_reject_pairs.push((src_fmt, dst_fmt, tag, 1));
            }
        }

        pub(super) fn record_format(&mut self, fmt: nvn::abi::Format) {
            if let Some((_, count)) = self.formats.iter_mut().find(|(f, _)| *f == fmt) {
                *count += 1;
            } else {
                self.formats.push((fmt, 1));
            }
        }

        pub(super) fn record_direct_reject(&mut self, reason: DirectReject) {
            match reason {
                DirectReject::Format => self.direct_reject.format += 1,
                DirectReject::Addr => self.direct_reject.addr += 1,
                DirectReject::Layout => self.direct_reject.layout += 1,
                DirectReject::Kind => self.direct_reject.kind += 1,
                DirectReject::Aspect => self.direct_reject.aspect += 1,
                DirectReject::NotImage => self.direct_reject.not_image += 1,
                DirectReject::Coverage => self.direct_reject.coverage += 1,
                DirectReject::Other => self.direct_reject.other += 1,
            }
        }

        pub(super) fn maybe_log(&self) {
            let total = self.to_raw + self.to_image + self.direct;
            if total < MIN_BRIDGES {
                return;
            }
            let claimed = LOG_COUNT.try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < MAX_LOGS).then_some(n + 1)
            });
            if claimed.is_ok() {
                let r = &self.direct_reject;
                let m = &self.select_miss;
                eprintln!(
                    "nvn.alias_diag: bridges={total} to_raw={} to_image={} direct={} unqualified_groups={} select_miss=(qualifier_none={},not_matched={},word_miss={},blocked={},translate_fail={},no_sel_mats={}) select_empty={} demand=(first={},full={},partial={}) direct_reject=(format={},addr={},layout={},kind={},aspect={},not_image={},coverage={},other={}) formats={:?} miss_samples={:?} op_bridges={:?} reject_pairs={:?}",
                    self.to_raw,
                    self.to_image,
                    self.direct,
                    self.unqualified_groups,
                    m.qualifier_none,
                    m.not_matched,
                    m.word_miss,
                    m.blocked,
                    m.translate_fail,
                    m.no_selection_materials,
                    m.empty_selected,
                    self.demand_first,
                    self.demand_full,
                    self.demand_partial,
                    r.format,
                    r.addr,
                    r.layout,
                    r.kind,
                    r.aspect,
                    r.not_image,
                    r.coverage,
                    r.other,
                    self.formats,
                    self.miss_samples,
                    self.op_bridges,
                    self.direct_reject_pairs,
                );
            }
        }
    }
}

mod state {
    //! Owned ordered effects survive prefix publication without borrowing Resources.
    use super::*;

    pub(super) struct CutState {
        pub(super) pending: Pending,
        // Planner-local knowledge of which image representations can be reused
        // by the next operation. Not an accepted range/word or CPU-owner delta.
        pub(super) replicas: replicas::Replicas,
        // Written `(surface_id, geometry)` entries whose overlapping direct-heap
        // aliases must be synchronized once the writer ceases to be active.
        pub(super) pending_writers: Vec<(u64, Arc<AliasGeometry>)>,
        // Incremented whenever an operation mutates raw/image word visibility.
        pub(super) words_gen: u64,
        pub(super) invalidated_words_overflow: bool,
        pub(super) invalidated_words_ranges: smallvec::SmallVec<[Range<u64>; 8]>,
        // 8-entry gap MRUs proving `[lo, hi)` free of images in immutable
        // `accepted.current` or the current `pending.current` generation.
        pub(super) accepted_gap_mru: [(u64, u64); 8],
        pub(super) pending_gap_mru: [(u64, u64); 8],
        pub(super) pending_gap_gen: u64,
        // O(1) 64-entry direct-mapped cache + 4-entry large-span MRUs for
        // `accepted.current` raw vs non-raw/hole coverage (tag: 0=empty, 1=raw, 2=non-raw/hole).
        pub(super) accepted_raw_cache: [(u64, u64, u8); 64],
        pub(super) accepted_raw_spans: [(u64, u64); 4],
        pub(super) accepted_non_raw_spans: [(u64, u64); 4],
        // O(1) 2-way set-associative (32x2 = 64 entries) cache + 2-entry large-span MRU
        // of `(start, end, epoch)` for already-applied `OwnerPlane::Raw` + `pending.words = None`
        // writes in this cut. `raw_write_epoch` bumps in O(1) on invalidation or `admit_gen` change.
        pub(super) raw_write_cache: [[(u64, u64, u64); 2]; 32],
        pub(super) raw_write_spans: [(u64, u64, u64); 2],
        pub(super) raw_write_epoch: u64,
        pub(super) raw_write_admit_gen: u64,
        pub(super) raw_write_buckets: [u64; 4],
        // 1-entry MRU `(phys_start, phys_end, pool_serial)` for `accepted.pool_index`.
        pub(super) last_pool: (u64, u64, u64),
        pub(super) diag: diag::BridgeDiag,
    }

    impl Default for CutState {
        fn default() -> Self {
            Self {
                pending: Pending::default(),
                replicas: replicas::Replicas::default(),
                pending_writers: Vec::new(),
                words_gen: 0,
                invalidated_words_overflow: false,
                invalidated_words_ranges: smallvec::SmallVec::new(),
                accepted_gap_mru: [(0, 0); 8],
                pending_gap_mru: [(0, 0); 8],
                pending_gap_gen: 0,
                accepted_raw_cache: [(0, 0, 0); 64],
                accepted_raw_spans: [(0, 0); 4],
                accepted_non_raw_spans: [(0, 0); 4],
                raw_write_cache: [[(0, 0, 0); 2]; 32],
                raw_write_spans: [(0, 0, 0); 2],
                raw_write_epoch: 1,
                raw_write_admit_gen: 0,
                raw_write_buckets: [0; 4],
                last_pool: (0, 0, 0),
                diag: diag::BridgeDiag::default(),
            }
        }
    }

    pub(super) struct Cut<'a> {
        pub(super) accepted: &'a Aliases,
        pub(super) state: &'a mut CutState,
    }

    impl<'a> Cut<'a> {
        pub(super) fn new(accepted: &'a Aliases, state: &'a mut CutState) -> Self {
            Self { accepted, state }
        }
    }

    impl CutState {
        #[inline]
        pub(super) fn record_word_invalidation(&mut self, range: Range<u64>) {
            if range.is_empty() || self.invalidated_words_overflow {
                return;
            }
            if let Some(existing) = self
                .invalidated_words_ranges
                .iter_mut()
                .find(|r| r.start <= range.end && range.start <= r.end)
            {
                existing.start = existing.start.min(range.start);
                existing.end = existing.end.max(range.end);
                return;
            }
            if self.invalidated_words_ranges.len() < 8 {
                self.invalidated_words_ranges.push(range);
            } else {
                self.invalidated_words_overflow = true;
            }
        }

        pub(super) fn reset_word_invalidations(&mut self) {
            self.invalidated_words_ranges.clear();
            self.invalidated_words_overflow = false;
        }

        #[inline]
        pub(super) fn clear_raw_write_mru(&mut self) {
            self.raw_write_epoch = self.raw_write_epoch.wrapping_add(1).max(1);
            self.raw_write_buckets = [0; 4];
        }

        #[inline]
        pub(super) fn raw_write_epoch_for(&mut self, admit_gen: u64) -> u64 {
            if self.raw_write_admit_gen != admit_gen {
                self.raw_write_admit_gen = admit_gen;
                self.raw_write_epoch = self.raw_write_epoch.wrapping_add(1).max(1);
                self.raw_write_buckets = [0; 4];
            }
            self.raw_write_epoch
        }

        pub(super) fn finish(mut self) -> (Pending, replicas::Replicas) {
            self.pending.raw_writes.seal();
            (self.pending, self.replicas)
        }

        pub(super) fn finish_with_diag(
            mut self,
        ) -> (
            Pending,
            replicas::Replicas,
            Vec<(u64, Arc<AliasGeometry>)>,
            diag::BridgeDiag,
        ) {
            self.pending.raw_writes.seal();
            (self.pending, self.replicas, self.pending_writers, self.diag)
        }
    }
}
pub(in crate::graphics::guest_memory) use prefix::AliasPrefix;
use state::{Cut, CutState};
mod writes {
    //! Content changes remain observable when an image's producer plane is unchanged.
    //! Retain one exact geometry per cut instead of reinserting its runs per draw.
    use super::*;

    #[derive(Default)]
    pub(super) struct Journal(platform::fast_hash::FastHashMap<usize, Arc<AliasGeometry>>);

    impl Journal {
        pub(super) fn overlaps(&self, range: &Range<u64>) -> bool {
            self.0
                .values()
                .any(|geometry| replicas::geometry_intersects(geometry, range))
        }

        pub(super) fn record(&mut self, geometry: &Arc<AliasGeometry>) {
            self.0
                .entry(Arc::as_ptr(geometry) as usize)
                .or_insert_with(|| geometry.clone());
        }

        pub(super) fn invalidate(&self, releases: &mut Intervals<HostVisible>) {
            for geometry in self.0.values() {
                if !releases.any() {
                    continue;
                }
                releases.remove_disjoint(&geometry.ranges);
            }
        }
    }

    /// Actual writes whose accepted raw owner did not need an overlay mutation.
    /// Sealed once after ordered preparation, before any submission observer uses it.
    #[derive(Default)]
    pub(super) struct RawJournal(Vec<Range<u64>>);

    impl RawJournal {
        pub(super) fn overlaps(&self, range: &Range<u64>) -> bool {
            self.0.iter().any(|r| overlap(r, range))
        }

        pub(super) fn record(&mut self, range: Range<u64>) {
            if let Some(last) = self.0.last_mut()
                && last.start <= range.end
                && range.start <= last.end
            {
                last.start = last.start.min(range.start);
                last.end = last.end.max(range.end);
            } else {
                self.0.push(range);
            }
        }

        pub(super) fn seal(&mut self) {
            coalesce(&mut self.0);
        }

        pub(super) fn invalidate(&self, releases: &mut Intervals<HostVisible>) {
            releases.remove_disjoint(&self.0);
        }
    }

    pub(super) fn coalesce(ranges: &mut Vec<Range<u64>>) {
        ranges.sort_unstable_by_key(|range| range.start);
        let mut count = 0;
        for index in 0..ranges.len() {
            if count != 0 && ranges[index].start <= ranges[count - 1].end {
                ranges[count - 1].end = ranges[count - 1].end.max(ranges[index].end);
            } else {
                ranges.swap(count, index);
                count += 1;
            }
        }
        ranges.truncate(count);
    }
}

#[derive(Clone)]
pub(super) struct Image {
    pub surface: nvn::Surface,
    pub geometry: Arc<AliasGeometry>,
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.surface.identity() == other.surface.identity()
            && Arc::ptr_eq(&self.geometry, &other.geometry)
    }
}

#[derive(Clone, PartialEq)]
enum OwnerPlane {
    Raw,
    CpuSeed,
    Image(Arc<Image>),
    /// The raw pool already has these bytes. The image identity only avoids
    /// a redundant upload; it is no longer the producer keeping them alive.
    Mirrored(nvn::WeakSurface),
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Aliases {
    current: Planes,
    pool_index: planes::PoolIndex,
    pool_index_rev: u64,
    coverage_epoch: planes::CoverageEpoch,
    pub(in crate::graphics::guest_memory) host_visible: HostReleases,
    replicas: replicas::Replicas,
    pending_writers: Vec<(u64, Arc<AliasGeometry>)>,
    dirty_cpu_ranges: Vec<Range<u64>>,
    words: Words,
    reported: u8,
}

#[derive(Default)]
pub(super) struct Pending {
    current: Planes,
    image_writes: writes::Journal,
    raw_writes: writes::RawJournal,
    words: Words,
    events: [usize; 3],
}

pub(super) struct Access {
    pub image: Image,
    pub read: bool,
    pub write: bool,
}

pub(in crate::graphics::guest_memory) struct AliasBatch<Programs = nvn::LinkedBatch> {
    programs: Programs,
    pending: Pending,
    replicas: replicas::Replicas,
    pending_writers: Vec<(u64, Arc<AliasGeometry>)>,
    dirty_cpu_ranges: Vec<Range<u64>>,
    bridges: usize,
    bytes: u64,
    direct: usize,
    diag: diag::BridgeDiag,
}

impl AliasBatch<nvn::BatchRecording> {
    pub(in crate::graphics::guest_memory) fn finish(self) -> Result<AliasBatch, BootFault> {
        Ok(AliasBatch {
            programs: self.programs.finish().map_err(fault)?,
            pending: self.pending,
            replicas: self.replicas,
            pending_writers: self.pending_writers,
            dirty_cpu_ranges: self.dirty_cpu_ranges,
            bridges: self.bridges,
            bytes: self.bytes,
            direct: self.direct,
            diag: self.diag,
        })
    }

    pub(in crate::graphics::guest_memory) fn submit_recording_after_releasing_seeded(
        self,
        aliases: &Aliases,
        device: &mut nvn::Device,
        producer: Option<&nvn::Submission>,
        raw: &[nvn::PhysicalSlice],
        blocked: usize,
        leading_seed: Option<nvn::Program>,
    ) -> Result<(AliasBatch<()>, nvn::Submission), BootFault> {
        let Self {
            programs,
            pending,
            replicas,
            pending_writers,
            dirty_cpu_ranges,
            bridges,
            bytes,
            direct,
            diag,
        } = self;
        aliases.revoke_writers(&pending);
        let receipt = programs
            .submit_after_releasing_seeded(device, producer, raw, blocked, leading_seed)
            .map_err(fault)?;
        if direct != 0 {
            platform::frame_trace::event(
                "nvn_alias_image_replica",
                format_args!("batch={} copies={direct}", receipt.value()),
            );
        }
        if bridges != 0 {
            platform::frame_trace::event(
                "nvn_alias_transfers_accepted",
                format_args!(
                    "batch={} transfers={bridges} direct={direct} exact_bytes={bytes}",
                    receipt.value(),
                ),
            );
        }
        Ok((
            AliasBatch {
                programs: (),
                pending,
                replicas,
                pending_writers,
                dirty_cpu_ranges,
                bridges,
                bytes,
                direct,
                diag,
            },
            receipt,
        ))
    }
}

impl AliasBatch {
    pub fn submit_after_releasing(
        &self,
        aliases: &Aliases,
        device: &mut nvn::Device,
        producer: Option<&nvn::Submission>,
        raw: &[nvn::PhysicalSlice],
        blocked: usize,
    ) -> Result<nvn::Submission, BootFault> {
        self.submit_after_releasing_seeded(aliases, device, producer, raw, blocked, None)
    }

    pub fn submit_after_releasing_seeded(
        &self,
        aliases: &Aliases,
        device: &mut nvn::Device,
        producer: Option<&nvn::Submission>,
        raw: &[nvn::PhysicalSlice],
        blocked: usize,
        leading_seed: Option<nvn::Program>,
    ) -> Result<nvn::Submission, BootFault> {
        aliases.revoke_writers(&self.pending);
        let receipt = self
            .programs
            .submit_after_releasing_seeded(device, producer, raw, blocked, leading_seed)
            .map_err(fault)?;
        if self.direct != 0 {
            platform::frame_trace::event(
                "nvn_alias_image_replica",
                format_args!("batch={} copies={}", receipt.value(), self.direct,),
            );
        }
        if self.bridges != 0 {
            platform::frame_trace::event(
                "nvn_alias_transfers_accepted",
                format_args!(
                    "batch={} transfers={} direct={} exact_bytes={}",
                    receipt.value(),
                    self.bridges,
                    self.direct,
                    self.bytes,
                ),
            );
        }
        Ok(receipt)
    }
}

impl Resources {
    pub fn submit_texels(
        &mut self,
        device: &mut nvn::Device,
        work: nvn::Program,
    ) -> Result<(), BootFault> {
        self.import_guarded_images(device, work.texture_surfaces())?;
        self.aliases.sync_pools(&self.pools);
        let plan = AliasPoints::build(self.pools.geometry(), &self.images, &work)?;
        let programs = [work];
        let batch = self.aliases.prepare(
            device,
            &programs,
            std::iter::once(&plan.points),
            LinkImages::new(&self.images, &self.pools),
            &[],
            WordLoan::new(self.space.as_ref(), None),
        )?;
        let receipt = batch.submit_after_releasing(&self.aliases, device, None, &[], 0)?;
        self.aliases.commit(batch, &receipt, &[]);
        Ok(())
    }
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn may_have_image(&self, range: &Range<u64>) -> bool {
        self.current.may_have_image(range)
    }

    pub(in crate::graphics::guest_memory) fn replicas_overlap(
        &self,
        prefix: Option<&AliasPrefix>,
        range: &Range<u64>,
    ) -> bool {
        match prefix {
            Some(prefix) => prefix.replicas_overlap(self, range),
            None => self.replicas.overlaps(range),
        }
    }

    pub fn commit<P>(
        &mut self,
        batch: AliasBatch<P>,
        receipt: &nvn::Submission,
        fault_releases: &[nvn::PhysicalSlice],
    ) {
        if batch.pending.events[0] != 0
            && platform::frame_trace::event_enabled("nvn_event_device_issue")
        {
            let [signals, adds, known] = batch.pending.events;
            platform::frame_trace::event(
                "nvn_event_device_issue",
                format_args!(
                    "batch={} signals={signals} adds={adds} known={known}",
                    receipt.value()
                ),
            );
        }
        self.accept(batch.pending, Some(receipt));
        self.replicas = batch.replicas;
        self.pending_writers = batch.pending_writers;
        if !batch.dirty_cpu_ranges.is_empty() {
            self.dirty_cpu_ranges.extend(batch.dirty_cpu_ranges);
        }
        self.commit_host_releases(fault_releases, receipt);
        if diag::active() {
            batch.diag.maybe_log();
        }
        if batch.bridges != 0 && self.reported < 4 {
            self.reported += 1;
            eprintln!(
                "nvn: accepted {} ordered GPU alias transfers ({} direct image replicas), {} exact texel bytes",
                batch.bridges, batch.direct, batch.bytes,
            );
        }
    }

    fn commit_host_releases(&self, spans: &[nvn::PhysicalSlice], receipt: &nvn::Submission) {
        let mut timestamps = receipt.released_timestamps().peekable();
        if spans.is_empty() && timestamps.peek().is_none() {
            return;
        }
        let mut committed = 0;
        let mut bytes = 0;
        let mut visible = self.host_visible.lock();
        // Both release classes consume the same accepted physical receipt
        // and final plane. Qualify against that plane under one ledger loan.
        let mut released = 0;
        for range in timestamps {
            released += usize::from(self.accept_raw_release(range, receipt, &mut visible.ranges));
        }
        for span in spans {
            let start = span.address();
            if self.accept_raw_release(start..start + span.size(), receipt, &mut visible.ranges) {
                committed += 1;
                bytes += span.size();
            }
        }
        drop(visible);
        if released != 0 {
            platform::frame_trace::event(
                "nvn_timestamp_host_release",
                format_args!("batch={} ranges={released}", receipt.value()),
            );
        }
        if !spans.is_empty() {
            platform::frame_trace::event(
                "nvn_fault_host_release",
                format_args!(
                    "batch={} nominated={} committed={committed} bytes={bytes}",
                    receipt.value(),
                    spans.len()
                ),
            );
        }
    }

    fn accept_raw_release(
        &self,
        range: Range<u64>,
        receipt: &nvn::Submission,
        visible: &mut Intervals<HostVisible>,
    ) -> bool {
        let mut cursor = range.start;
        for (part, plane) in self.current.overlaps(range.clone()) {
            if part.start != cursor || !matches!(plane, OwnerPlane::Raw | OwnerPlane::Mirrored(_)) {
                return false;
            }
            cursor = part.end;
        }
        if cursor != range.end {
            return false;
        }
        visible.set(range, HostVisible::new(receipt.clone()));
        true
    }

    fn revoke_writers(&self, pending: &Pending) {
        let mut visible = self.host_visible.lock();
        visible.ranges.remove_overlaps(&pending.current);
        pending.raw_writes.invalidate(&mut visible.ranges);
        // The producer plane can stay the same while its contents change.
        // Invalidate those writes even when no byte-ledger update was needed.
        pending.image_writes.invalidate(&mut visible.ranges);
    }

    pub(in crate::graphics::guest_memory) fn revoke_cpu_seeds(&self, seeds: &[SeedRange]) {
        let mut visible = self.host_visible.lock();
        for seed in seeds {
            visible.ranges.remove(seed.range.clone());
        }
    }

    pub(in crate::graphics::guest_memory) fn sync_pools(
        &mut self,
        pools: &super::super::pool::Index,
    ) {
        let rev = pools.physical_ranges_rev();
        if self.pool_index_rev == rev {
            return;
        }
        self.pool_index_rev = rev;
        let mut added = false;
        for &(start, end, serial) in pools.physical_ranges() {
            let phys = start..end;
            if self.pool_index.register(serial, phys.clone()) {
                self.current.on_pool_registered(serial, &phys);
                added = true;
            }
        }
        if added && self.current.has_unmapped_images() {
            self.current.reclassify_images(&self.pool_index);
        }
    }

    fn accept(&mut self, pending: Pending, receipt: Option<&nvn::Submission>) {
        self.current.commit(pending.current, &self.pool_index);
        self.words.commit(pending.words, receipt);
    }

    pub fn retire_pool(&mut self, range: Range<u64>) {
        self.host_visible.lock().ranges.remove(range.clone());
        self.words.retire(range.clone());
        self.replicas.retire(&range);
        self.pending_writers
            .retain(|(_, geom)| !geom.ranges.iter().any(|r| overlap(r, &range)));
        self.dirty_cpu_ranges.retain(|r| !overlap(r, &range));
        self.current.remove(range.clone(), &self.pool_index);
        self.pool_index.retire(&range);
        self.current.maybe_refresh_image_extents(&self.pool_index);
        self.coverage_epoch = planes::CoverageEpoch::default();
    }

    pub(in crate::graphics::guest_memory) fn unowned(&self, range: Range<u64>) -> Vec<Range<u64>> {
        self.current.gaps(range)
    }

    pub fn cpu_seed_covers(&self, range: Range<u64>) -> bool {
        self.current
            .overlaps(range.clone())
            .next()
            .is_some_and(|(part, owner)| part == range && matches!(owner, OwnerPlane::CpuSeed))
    }

    pub fn apply_cpu_seeds(&mut self, seeds: &[SeedRange]) {
        for seed in seeds {
            self.write_raw_plane(seed.range.clone(), OwnerPlane::CpuSeed);
            self.dirty_cpu_ranges.push(seed.range.clone());
            self.words.seed(seed);
        }
        self.current.maybe_refresh_image_extents(&self.pool_index);
    }

    /// Host-coherent raw bytes already reside at these exact physical
    /// addresses. There is no upload or retained immutable word payload.
    pub(in crate::graphics::guest_memory) fn apply_direct_cpu_seeds(
        &mut self,
        ranges: impl IntoIterator<Item = Range<u64>>,
    ) {
        let mut visible = self.host_visible.lock();
        for range in ranges {
            visible.ranges.remove(range.clone());
            self.words.retire(range.clone());
            raw_words::clear_direct_image_shadows(&range);
            self.replicas.invalidate(&range, None);
            self.dirty_cpu_ranges.push(range.clone());
            self.current
                .set(range, OwnerPlane::CpuSeed, &self.pool_index);
        }
        self.current.maybe_refresh_image_extents(&self.pool_index);
    }

    fn write_raw_plane(&mut self, range: Range<u64>, plane: OwnerPlane) {
        self.words.invalidate(range.clone());
        self.replicas.invalidate(&range, None);
        self.current.set(range, plane, &self.pool_index);
    }

    pub fn prepare<'p>(
        &mut self,
        device: &mut nvn::Device,
        programs: &[nvn::Program],
        points: impl Iterator<Item = &'p AliasPoints> + Clone,
        mut images: LinkImages<'_>,
        seeds: &[SeedRange],
        mut loan: WordLoan<'_>,
    ) -> Result<AliasBatch, BootFault> {
        let _trace = platform::frame_trace::Span::begin(
            "nvn_issue_aliases",
            format_args!("programs={}", programs.len()),
        );
        let mut prefix = self.prefix(None);
        prefix.seed(self, seeds);
        for (program, points) in programs.iter().zip(points) {
            prefix.append_plan(
                self,
                device,
                program,
                points,
                &mut images,
                &mut loan,
                Vec::new(),
                |_, _, _, _| Ok(false),
            )?;
            loan.finish_operation();
        }
        if prefix.programs() != programs.len() {
            return Err(fault("ordered alias prefix changed programme sequence"));
        }
        prefix.seal(device)?.finish()
    }
}

pub(super) struct Bridge {
    pub index: usize,
    pub image: Image,
    pub mask: BridgeMask,
    pub to_raw: bool,
    pub replica: Option<Box<nvn::ImageReplica>>,
}

pub(super) enum BridgeMask {
    Exact(Vec<Range<u64>>),
    Repair(Box<nvn::tiling::DepthRepair>),
}

impl std::ops::Deref for BridgeMask {
    type Target = [Range<u64>];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Exact(runs) => runs,
            Self::Repair(plan) => plan.required(),
        }
    }
}

impl Bridge {
    fn transfer(&self) -> nvn::AliasTransfer<'_> {
        let geometry = &self.image.geometry;
        nvn::AliasTransfer {
            before: self.index,
            image: &self.image.surface,
            raw: &geometry.backing,
            region: geometry.region.as_deref().unwrap(),
            mask: &self.mask,
            repair: match &self.mask {
                BridgeMask::Exact(_) => None,
                BridgeMask::Repair(plan) => Some(plan),
            },
            to_raw: self.to_raw,
            replica: self.replica.as_deref(),
        }
    }

    fn into_owned_transfer(self) -> nvn::tiling::OwnedAliasTransfer {
        let (mask, repair) = match self.mask {
            BridgeMask::Exact(runs) => (runs, None),
            BridgeMask::Repair(plan) => (Vec::new(), Some(plan)),
        };
        let geometry = &self.image.geometry;
        nvn::tiling::OwnedAliasTransfer {
            before: self.index,
            image: self.image.surface,
            raw: geometry.backing.clone(),
            region: geometry.region.as_ref().unwrap().clone(),
            mask,
            repair,
            to_raw: self.to_raw,
            replica: self.replica,
        }
    }

    fn bytes(&self) -> u64 {
        let ranges: &[Range<u64>] = if self.replica.is_some() {
            &self.image.geometry.ranges
        } else {
            &self.mask
        };
        ranges.iter().map(|r| r.end - r.start).sum()
    }
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}
