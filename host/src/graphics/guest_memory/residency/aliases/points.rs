//! Resolve each bound material's immutable regions once per live mapping.
//! Only geometry is reusable; ordered alias authority is decided at submission.
use super::*;
use selection::Bound;
use std::{
    ops::Deref,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

const MAX_PROGRAM_RAW_SPANS: usize = 32;
const MAX_PROGRAM_RAW_WRITE_SPANS: usize = 64;
const RAW_SPAN_MERGE_GAP: u64 = 4096;
const SPLIT_THRESHOLD: u64 = 2 * 1024 * 1024;

pub(super) struct ProgramRawSummary {
    pub raw_buckets: [u64; 4],
    pub raw_chunks: planes::ImageChunkMap,
    pub raw_pools: planes::PoolSet,
    pub raw_pools_complete: bool,
    pub has_raw_writes: bool,
    pub raw_envelope: Option<Range<u64>>,
    /// Sorted, disjoint coalesced raw access spans across the whole program
    /// (valid when `raw_spans_complete` is true).
    pub raw_spans: smallvec::SmallVec<[Range<u64>; 8]>,
    pub raw_spans_complete: bool,
    /// Sorted, disjoint coalesced raw WRITE spans across the whole program
    /// (valid when `raw_write_spans_complete` is true).
    pub raw_write_spans: smallvec::SmallVec<[Range<u64>; 4]>,
    pub raw_write_spans_complete: bool,
    /// Cached `accepted.current.image_insert_gen()` at which this program's raw
    /// spans were proven disjoint from all live accepted images (0 = uncached).
    pub clean_accepted_gen: AtomicU64,
    /// Whole-chunk alias fast-path metadata precomputed once on `nvn-record-*`.
    pub has_any_selection: bool,
    /// True when `!has_any_selection` OR every selection `AliasPoint` carries a
    /// `whole_program_safe` worker-built `Preselected` whose words, strided
    /// ranges, epochs, and exact selected effects are summarized below.
    pub all_selections_preselected: bool,
    pub preselected_mapping_revision: AtomicU64,
    pub preselected_image_epoch: AtomicU64,
    pub preselected_mapping: MappingProof,
    pub preselected_missing_surfaces: Box<[u64]>,
    pub preselected_words: Box<[(u64, u32)]>,
    pub preselected_strided: Box<[(u64, u32, u64)]>,
    /// Indices into `AliasPoints::points` whose `Preselected` owns ordered bindings.
    pub preselected_binding_points: smallvec::SmallVec<[usize; 8]>,
    pub has_cpu_image_inputs: bool,
    pub has_raw_producers: bool,
    pub all_writers_proved: bool,
    pub intra_raw_image_disjoint: bool,
    pub intra_write_read_image_disjoint: bool,
    pub unique_read_effects: Box<[Arc<rows::Effect>]>,
    pub unique_write_effects: smallvec::SmallVec<[Arc<rows::Effect>; 4]>,
    pub unique_write_geometries: smallvec::SmallVec<[Arc<AliasGeometry>; 4]>,
    pub all_reads_ready_owner: AtomicU64,
    pub all_reads_ready_epoch: AtomicU64,
    pub all_writers_covered_epoch: AtomicU64,
}

impl Clone for ProgramRawSummary {
    fn clone(&self) -> Self {
        Self {
            raw_buckets: self.raw_buckets,
            raw_chunks: self.raw_chunks.clone(),
            raw_pools: self.raw_pools.clone(),
            raw_pools_complete: self.raw_pools_complete,
            has_raw_writes: self.has_raw_writes,
            raw_envelope: self.raw_envelope.clone(),
            raw_spans: self.raw_spans.clone(),
            raw_spans_complete: self.raw_spans_complete,
            raw_write_spans: self.raw_write_spans.clone(),
            raw_write_spans_complete: self.raw_write_spans_complete,
            clean_accepted_gen: AtomicU64::new(self.clean_accepted_gen.load(Ordering::Relaxed)),
            has_any_selection: self.has_any_selection,
            all_selections_preselected: self.all_selections_preselected,
            preselected_mapping_revision: AtomicU64::new(
                self.preselected_mapping_revision.load(Ordering::Relaxed),
            ),
            preselected_image_epoch: AtomicU64::new(
                self.preselected_image_epoch.load(Ordering::Relaxed),
            ),
            preselected_mapping: self.preselected_mapping.clone(),
            preselected_missing_surfaces: self.preselected_missing_surfaces.clone(),
            preselected_words: self.preselected_words.clone(),
            preselected_strided: self.preselected_strided.clone(),
            preselected_binding_points: self.preselected_binding_points.clone(),
            has_cpu_image_inputs: self.has_cpu_image_inputs,
            has_raw_producers: self.has_raw_producers,
            all_writers_proved: self.all_writers_proved,
            intra_raw_image_disjoint: self.intra_raw_image_disjoint,
            intra_write_read_image_disjoint: self.intra_write_read_image_disjoint,
            unique_read_effects: self.unique_read_effects.clone(),
            unique_write_effects: self.unique_write_effects.clone(),
            unique_write_geometries: self.unique_write_geometries.clone(),
            all_reads_ready_owner: AtomicU64::new(
                self.all_reads_ready_owner.load(Ordering::Relaxed),
            ),
            all_reads_ready_epoch: AtomicU64::new(
                self.all_reads_ready_epoch.load(Ordering::Relaxed),
            ),
            all_writers_covered_epoch: AtomicU64::new(
                self.all_writers_covered_epoch.load(Ordering::Relaxed),
            ),
        }
    }
}

impl Default for ProgramRawSummary {
    fn default() -> Self {
        Self {
            raw_buckets: [0; 4],
            raw_chunks: planes::ImageChunkMap::default(),
            raw_pools: planes::PoolSet::default(),
            raw_pools_complete: true,
            has_raw_writes: false,
            raw_envelope: None,
            raw_spans: smallvec::SmallVec::new(),
            raw_spans_complete: true,
            raw_write_spans: smallvec::SmallVec::new(),
            raw_write_spans_complete: true,
            clean_accepted_gen: AtomicU64::new(0),
            has_any_selection: false,
            all_selections_preselected: true,
            preselected_mapping_revision: AtomicU64::new(0),
            preselected_image_epoch: AtomicU64::new(0),
            preselected_mapping: MappingProof::default(),
            preselected_missing_surfaces: Box::default(),
            preselected_words: Box::default(),
            preselected_strided: Box::default(),
            preselected_binding_points: smallvec::SmallVec::new(),
            has_cpu_image_inputs: false,
            has_raw_producers: false,
            all_writers_proved: true,
            intra_raw_image_disjoint: true,
            intra_write_read_image_disjoint: true,
            unique_read_effects: Box::default(),
            unique_write_effects: smallvec::SmallVec::new(),
            unique_write_geometries: smallvec::SmallVec::new(),
            all_reads_ready_owner: AtomicU64::new(0),
            all_reads_ready_epoch: AtomicU64::new(0),
            all_writers_covered_epoch: AtomicU64::new(0),
        }
    }
}

impl ProgramRawSummary {
    #[inline]
    pub(super) fn overlaps_any(&self, ranges: &[Range<u64>]) -> bool {
        let Some(env) = &self.raw_envelope else {
            return false;
        };
        let (Some(first), Some(last)) = (ranges.first(), ranges.last()) else {
            return false;
        };
        if last.end <= env.start || first.start >= env.end {
            return false;
        }
        if !self.raw_chunks.may_overlap_range(first.start, last.end) {
            return false;
        }
        if !self.raw_spans_complete {
            return ranges
                .iter()
                .any(|r| self.raw_chunks.may_overlap_range(r.start, r.end));
        }
        let spans = self.raw_spans.as_slice();
        if spans.len() <= ranges.len() {
            for s in spans {
                if s.end <= first.start {
                    continue;
                }
                if s.start >= last.end {
                    break;
                }
                let pos = ranges.partition_point(|r| r.end <= s.start);
                if let Some(r) = ranges.get(pos)
                    && r.start < s.end
                {
                    return true;
                }
            }
        } else {
            for r in ranges {
                let pos = spans.partition_point(|s| s.end <= r.start);
                if let Some(s) = spans.get(pos)
                    && s.start < r.end
                {
                    return true;
                }
            }
        }
        false
    }
}

#[inline]
fn record_program_raw_span(
    spans: &mut smallvec::SmallVec<[Range<u64>; 8]>,
    complete: &mut bool,
    start: u64,
    end: u64,
) {
    if !*complete || start >= end {
        return;
    }
    let pos = spans.partition_point(|s| s.end.saturating_add(RAW_SPAN_MERGE_GAP) < start);
    if pos < spans.len() && spans[pos].start <= end.saturating_add(RAW_SPAN_MERGE_GAP) {
        let mut lo = spans[pos].start.min(start);
        let mut hi = spans[pos].end.max(end);
        let mut merge_end = pos + 1;
        while merge_end < spans.len()
            && spans[merge_end].start <= hi.saturating_add(RAW_SPAN_MERGE_GAP)
        {
            lo = lo.min(spans[merge_end].start);
            hi = hi.max(spans[merge_end].end);
            merge_end += 1;
        }
        spans[pos] = lo..hi;
        if merge_end > pos + 1 {
            spans.drain(pos + 1..merge_end);
        }
    } else if spans.len() < MAX_PROGRAM_RAW_SPANS {
        spans.insert(pos, start..end);
    } else {
        *complete = false;
        spans.clear();
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct AliasPoints {
    points: Vec<AliasPoint>,
    writers: OnceLock<ImageWriters>,
    selectors: bool,
    raw_summary: ProgramRawSummary,
}

impl Deref for AliasPoints {
    type Target = [AliasPoint];
    fn deref(&self) -> &Self::Target {
        &self.points
    }
}

impl AliasPoints {
    pub(super) fn raw_summary(&self) -> &ProgramRawSummary {
        &self.raw_summary
    }

    pub(in crate::graphics::guest_memory) fn has_word_selectors(&self) -> bool {
        self.selectors
    }

    /// Returns `true` iff any skipped `AliasPoint` has any raw buffer write.
    pub(in crate::graphics::guest_memory) fn cpu_skips_have_raw_writes(
        &self,
        skips: &[Range<usize>],
    ) -> bool {
        let is_skipped = |idx: usize| -> bool {
            let pos = skips.partition_point(|r| r.end <= idx);
            skips.get(pos).is_some_and(|r| r.start <= idx)
        };
        self.points
            .iter()
            .any(|point| point.has_raw_writes && is_skipped(point.index))
    }

    /// Derive an `AliasPoints` plan for `filtered = original.without_cpu_skips(device, skips)`
    /// in O(N_points) by filtering retained `AliasPoint`s, remapping `index` and
    /// `source_point`, and recomputing `ProgramRawSummary` without touching
    /// `images.entries()`, `visit_launch_pool_spans`, `WriterProof::admit`, or `BoundSelector`.
    pub(in crate::graphics::guest_memory) fn derive_cpu_skips(
        &self,
        original: &nvn::Program,
        filtered: &nvn::Program,
        skips: &[Range<usize>],
    ) -> Option<Self> {
        if skips.is_empty()
            || skips.iter().any(|r| r.is_empty())
            || skips.windows(2).any(|w| w[0].end > w[1].start)
        {
            return None;
        }
        let orig_aps = original.access_points();
        let filt_aps = filtered.access_points();
        let mut rows = Vec::with_capacity(self.points.len().min(filt_aps.len()));
        let mut skip_idx = 0usize;
        let mut removed = 0usize;
        let mut pt_idx = 0usize;
        let mut filt_idx = 0usize;

        let mut selectors = false;
        let mut program_raw_buckets = [0u64; 4];
        let mut program_raw_chunks = planes::ImageChunkMap::default();
        let mut program_raw_pools = planes::PoolSet::default();
        let mut program_raw_pools_complete = true;
        let mut program_has_raw_writes = false;
        let mut program_min_addr = u64::MAX;
        let mut program_max_addr = 0u64;
        let mut has_any_selection = false;
        let mut has_raw_producers = false;
        let mut all_writers_proved = true;

        for (orig_sp, orig_ap) in orig_aps.iter().enumerate() {
            while skip_idx < skips.len() && skips[skip_idx].end <= orig_ap.index {
                removed += skips[skip_idx].len();
                skip_idx += 1;
            }
            let skipped = skip_idx < skips.len() && skips[skip_idx].start <= orig_ap.index;
            let matched_pt = self
                .points
                .get(pt_idx)
                .filter(|p| p.source_point == orig_sp);
            if matched_pt.is_some() {
                pt_idx += 1;
            }
            if skipped {
                continue;
            }
            let new_index = orig_ap.index.checked_sub(removed)?;
            let filt_ap = filt_aps.get(filt_idx)?;
            if filt_ap.index != new_index {
                return None;
            }
            debug_assert_eq!(filt_ap.physical.is_empty(), orig_ap.physical.is_empty());
            debug_assert_eq!(filt_ap.materials().len(), orig_ap.materials().len());
            let new_source_point = filt_idx;
            filt_idx += 1;
            let Some(orig_pt) = matched_pt else {
                continue;
            };
            if orig_pt.index != orig_ap.index {
                return None;
            }
            let derived = orig_pt.clone_reindexed(new_index, new_source_point);
            selectors |= derived.materials().iter().any(|g| g.qualifier.is_some());
            program_raw_buckets = planes::buckets_or(program_raw_buckets, derived.raw_buckets);
            if !derived.raw_chunks.is_empty() {
                program_raw_chunks.union_from(&derived.raw_chunks);
            }
            if let Some(env) = &derived.raw_envelope {
                program_min_addr = program_min_addr.min(env.start);
                program_max_addr = program_max_addr.max(env.end);
            }
            program_has_raw_writes |= derived.has_raw_writes;
            if !derived.raw_pools_complete {
                program_raw_pools_complete = false;
            } else if program_raw_pools_complete {
                program_raw_pools.union_from(&derived.raw_pools);
            }
            has_any_selection |= derived.selection;
            if !has_raw_producers && filtered.raw_producer(derived.index).is_some() {
                has_raw_producers = true;
            }
            all_writers_proved &= derived.writers.is_some();
            rows.push(derived);
        }
        if pt_idx != self.points.len() || filt_idx != filt_aps.len() {
            return None;
        }

        let (raw_spans, raw_spans_complete) = if program_min_addr >= program_max_addr {
            (smallvec::SmallVec::new(), true)
        } else if self.raw_summary.raw_spans_complete {
            let spans = self
                .raw_summary
                .raw_spans
                .iter()
                .filter(|s| {
                    s.end > program_min_addr
                        && s.start < program_max_addr
                        && program_raw_chunks.may_overlap_range(s.start, s.end)
                })
                .cloned()
                .collect();
            (spans, true)
        } else {
            (smallvec::SmallVec::new(), false)
        };

        let mut raw_write_spans: smallvec::SmallVec<[Range<u64>; 4]> = smallvec::SmallVec::new();
        let mut raw_write_spans_complete = false;
        if let Some(ranges) = filtered.raw_write_ranges_if_sealed() {
            raw_write_spans_complete = true;
            for range in ranges {
                if range.is_empty() {
                    continue;
                }
                program_has_raw_writes = true;
                if raw_write_spans.len() < MAX_PROGRAM_RAW_WRITE_SPANS {
                    raw_write_spans.push(range);
                } else {
                    raw_write_spans_complete = false;
                    raw_write_spans.clear();
                    break;
                }
            }
        }

        let raw_summary = ProgramRawSummary {
            raw_buckets: program_raw_buckets,
            raw_chunks: program_raw_chunks,
            raw_pools: program_raw_pools,
            raw_pools_complete: program_raw_pools_complete,
            has_raw_writes: program_has_raw_writes,
            raw_envelope: (program_min_addr < program_max_addr)
                .then_some(program_min_addr..program_max_addr),
            raw_spans,
            raw_spans_complete,
            raw_write_spans,
            raw_write_spans_complete,
            clean_accepted_gen: AtomicU64::new(0),
            has_any_selection,
            all_selections_preselected: !has_any_selection,
            preselected_mapping_revision: AtomicU64::new(0),
            preselected_image_epoch: AtomicU64::new(0),
            preselected_mapping: MappingProof::default(),
            preselected_missing_surfaces: Box::default(),
            preselected_words: Box::default(),
            preselected_strided: Box::default(),
            preselected_binding_points: smallvec::SmallVec::new(),
            has_cpu_image_inputs: false,
            has_raw_producers,
            all_writers_proved,
            intra_raw_image_disjoint: true,
            intra_write_read_image_disjoint: true,
            unique_read_effects: Box::default(),
            unique_write_effects: smallvec::SmallVec::new(),
            unique_write_geometries: smallvec::SmallVec::new(),
            all_reads_ready_owner: AtomicU64::new(0),
            all_reads_ready_epoch: AtomicU64::new(0),
            all_writers_covered_epoch: AtomicU64::new(0),
        };
        let mut alias_points = AliasPoints {
            points: rows,
            writers: OnceLock::new(),
            selectors,
            raw_summary,
        };
        alias_points.populate_summary(true);
        Some(alias_points)
    }

    /// Returns `true` iff every skipped `AliasPoint` has proved writers and every
    /// image geometry written by a skipped op is also written by at least one
    /// unskipped op in this `Program`.
    pub(in crate::graphics::guest_memory) fn cpu_skips_covered_by_live_writers(
        &self,
        skips: &[Range<usize>],
    ) -> bool {
        let is_skipped = |idx: usize| -> bool {
            let pos = skips.partition_point(|r| r.end <= idx);
            skips.get(pos).is_some_and(|r| r.start <= idx)
        };
        let mut live_geoms: smallvec::SmallVec<[usize; 8]> = smallvec::SmallVec::new();
        for point in &self.points {
            if !is_skipped(point.index) {
                point.visit_groups(None, |group| {
                    for access in group.writes() {
                        let gptr = Arc::as_ptr(&access.image.geometry) as usize;
                        if !live_geoms.contains(&gptr) {
                            live_geoms.push(gptr);
                        }
                    }
                });
            }
        }
        for point in &self.points {
            if is_skipped(point.index) {
                if point.writers.is_none() {
                    return false;
                }
                let mut covered = true;
                point.visit_groups(None, |group| {
                    for access in group.writes() {
                        let gptr = Arc::as_ptr(&access.image.geometry) as usize;
                        if !live_geoms.contains(&gptr) {
                            covered = false;
                        }
                    }
                });
                if !covered {
                    return false;
                }
            }
        }
        true
    }

    pub(super) fn image_writers(&self) -> &ImageWriters {
        self.writers.get_or_init(|| {
            let mut writers = Vec::new();
            for point in &self.points {
                point.visit_groups(None, |group| writers.extend(group.writes()));
            }
            ImageWriters::new(writers.into_iter())
        })
    }

    pub(in crate::graphics::guest_memory) fn needs_image_entries(program: &nvn::Program) -> bool {
        program.access_points().iter().any(|point| {
            point.images().is_some()
                || point
                    .materials()
                    .iter()
                    .flatten()
                    .any(|dir| dir.texture_accesses().len() != 0 || dir.ordered_count() != 0)
        })
    }

    pub(in crate::graphics::guest_memory) fn build(
        pools: GeometryPools<'_>,
        images: &super::Registry,
        program: &nvn::Program,
        image_epoch: u64,
        preselect: bool,
    ) -> Result<AliasGeometryPlan, BootFault> {
        let metadata = if Self::needs_image_entries(program) {
            let mut entries = images.entries()?;
            entries.collect_alias_metadata(pools, program)?
        } else {
            AliasMetadata::default()
        };
        Ok(Self::finalize(
            pools,
            images,
            program,
            metadata,
            image_epoch,
            preselect,
        ))
    }

    pub(in crate::graphics::guest_memory) fn finalize(
        pools: GeometryPools<'_>,
        images: &super::Registry,
        program: &nvn::Program,
        metadata: AliasMetadata,
        image_epoch: u64,
        preselect: bool,
    ) -> AliasGeometryPlan {
        let pool_phys = pools.index.physical_ranges();
        let access_points = program.access_points();
        let mut rows = Vec::with_capacity(access_points.len());
        let mut selectors = false;
        let mut meta_points = metadata.points;
        let mut meta_idx = 0usize;
        let mut last_pool: (u64, u64, u64) = (0, 0, 0);
        let mut program_raw_buckets = [0u64; 4];
        let mut program_raw_chunks = planes::ImageChunkMap::default();
        let mut program_raw_pools = planes::PoolSet::default();
        let mut program_raw_pools_complete = true;
        let mut program_has_raw_writes = false;
        let mut program_min_addr = u64::MAX;
        let mut program_max_addr = 0u64;
        let mut program_raw_spans: smallvec::SmallVec<[Range<u64>; 8]> = smallvec::SmallVec::new();
        let mut program_raw_spans_complete = true;
        let mut has_any_selection = false;
        let mut has_raw_producers = false;
        let mut all_writers_proved = true;
        let mut last_writer_proof: Option<(usize, replicas::WriterProof)> = None;
        for (source_point, point) in access_points.iter().enumerate() {
            let (point_images, materials, writers_complete) = if meta_idx < meta_points.len()
                && meta_points[meta_idx].source_point == source_point
            {
                let m = &mut meta_points[meta_idx];
                meta_idx += 1;
                (
                    m.images.take(),
                    std::mem::take(&mut m.materials),
                    m.writers_complete,
                )
            } else {
                (None, Vec::new(), true)
            };
            if !point.physical.is_empty() || point_images.is_some() || !materials.is_empty() {
                let word_selectors = materials.iter().any(|group| group.qualifier.is_some());
                let selection = word_selectors
                    || materials
                        .iter()
                        .any(|group| group.material.ordered_count() != 0);
                selectors |= word_selectors;
                let mut raw_buckets = [0u64; 4];
                let mut raw_pools = planes::PoolSet::default();
                let mut raw_chunks = planes::ImageChunkMap::default();
                let mut raw_pools_complete = true;
                let mut has_raw_writes = false;
                let mut min_addr = u64::MAX;
                let mut max_addr = 0u64;
                if !point.physical.is_empty() {
                    if let Some((envelope, buckets, writes)) = point.physical.launch_summary() {
                        has_raw_writes = writes;
                        raw_buckets = buckets;
                        program_raw_buckets = planes::buckets_or(program_raw_buckets, buckets);
                        if let Some(env) = envelope {
                            min_addr = env.start;
                            max_addr = env.end;
                            collect_launch_raw_footprint(
                                &point.physical,
                                &env,
                                pool_phys,
                                &mut last_pool,
                                &mut raw_chunks,
                                &mut raw_pools,
                                &mut raw_pools_complete,
                                &mut program_raw_spans,
                                &mut program_raw_spans_complete,
                            );
                        }
                    } else {
                        for access in point.physical.iter() {
                            if access.size == 0 {
                                continue;
                            }
                            let start = access.address;
                            let end = start.saturating_add(access.size);
                            min_addr = min_addr.min(start);
                            max_addr = max_addr.max(end);
                            raw_chunks.mark_range(start, end);
                            record_program_raw_span(
                                &mut program_raw_spans,
                                &mut program_raw_spans_complete,
                                start,
                                end,
                            );
                            let rb = planes::range_buckets(start, end);
                            raw_buckets = planes::buckets_or(raw_buckets, rb);
                            program_raw_buckets = planes::buckets_or(program_raw_buckets, rb);
                            if access.write {
                                has_raw_writes = true;
                            }
                            if raw_pools_complete {
                                if let Some(serial) =
                                    lookup_pool(pool_phys, &mut last_pool, start, end)
                                {
                                    raw_pools.insert(serial);
                                } else {
                                    raw_pools_complete = false;
                                }
                            }
                        }
                    }
                }
                if !raw_chunks.is_empty() {
                    program_raw_chunks.union_from(&raw_chunks);
                }
                if min_addr < max_addr {
                    program_min_addr = program_min_addr.min(min_addr);
                    program_max_addr = program_max_addr.max(max_addr);
                }
                program_has_raw_writes |= has_raw_writes;
                if !raw_pools_complete {
                    program_raw_pools_complete = false;
                } else if program_raw_pools_complete {
                    program_raw_pools.union_from(&raw_pools);
                }
                let raw_envelope = (min_addr < max_addr).then_some(min_addr..max_addr);
                let mut derived = AliasPoint {
                    index: point.index,
                    source_point,
                    raw_writers: OnceLock::new(),
                    selection,
                    images: point_images,
                    materials: (!materials.is_empty()).then(|| Arc::from(materials)),
                    writers: None,
                    selector_writers: OnceLock::new(),
                    raw_buckets,
                    raw_pools,
                    raw_chunks,
                    raw_pools_complete,
                    has_raw_writes,
                    raw_envelope,
                    clean_accepted_gen: AtomicU64::new(0),
                    preselected: std::sync::Mutex::new(None),
                };
                // Concrete writers are already retained in material rows.
                // Ordered/deferred linking can add only read-only sampled
                // views, and rejects an ordered writable descriptor. Prove
                // the full writer set once, before any optional selection.
                // A failed full proof is not a fault until the actual subset
                // reaches issue; keep that existing operation-time check.
                if writers_complete {
                    let cached_proof = (!has_raw_writes)
                        .then(|| {
                            let img_eff = derived.images.as_ref()?;
                            let img_ptr = Arc::as_ptr(img_eff) as usize;
                            let (prev_ptr, prev_proof) = last_writer_proof.as_ref()?;
                            if *prev_ptr != img_ptr {
                                return None;
                            }
                            // Verify no material carries any writer before reusing.
                            let mats_read_only = derived
                                .materials()
                                .iter()
                                .all(|m| m.effects.iter().all(|e| rows::Group::new(e).read_only()));
                            mats_read_only.then(|| prev_proof.clone())
                        })
                        .flatten();
                    let proof = if let Some(proof) = cached_proof {
                        Some(proof)
                    } else {
                        // Prove a superset, independent of current registration.
                        // The ordered cut still consumes only live guest bytes.
                        let mut mat_has_writer = false;
                        let mut writers: smallvec::SmallVec<[_; 8]> = smallvec::SmallVec::new();
                        for m in derived.materials() {
                            for eff in m.effects.iter() {
                                let group = rows::Group::new(eff);
                                if !group.read_only() {
                                    mat_has_writer = true;
                                    writers.extend(group.writes());
                                }
                            }
                        }
                        if let Some(eff) = &derived.images {
                            let group = rows::Group::new(eff);
                            if !group.read_only() {
                                writers.extend(group.writes());
                            }
                        }
                        let admitted = if writers.is_empty() {
                            Some(replicas::WriterProof::empty())
                        } else if !has_raw_writes {
                            replicas::WriterProof::admit_ranges(&[], writers.into_iter())
                        } else if writers.len() == 1 {
                            replicas::WriterProof::admit(
                                point.physical.potential_writers(),
                                writers.into_iter(),
                            )
                        } else {
                            let raw_w: smallvec::SmallVec<[Range<u64>; 4]> = point
                                .physical
                                .potential_writers()
                                .filter(|r| r.size != 0)
                                .map(|r| r.address..r.address + r.size)
                                .collect();
                            replicas::WriterProof::admit_ranges(&raw_w, writers.into_iter())
                        };
                        if !has_raw_writes
                            && !mat_has_writer
                            && let (Some(img_eff), Some(proof)) =
                                (derived.images.as_ref(), admitted.as_ref())
                        {
                            last_writer_proof =
                                Some((Arc::as_ptr(img_eff) as usize, proof.clone()));
                        }
                        admitted
                    };
                    derived.writers = proof;
                }
                has_any_selection |= derived.selection;
                if !has_raw_producers && program.raw_producer(derived.index).is_some() {
                    has_raw_producers = true;
                }
                all_writers_proved &= derived.writers.is_some();
                rows.push(derived);
            }
        }
        let mut missing_surfaces = metadata.missing_surfaces;
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        let mut raw_write_spans: smallvec::SmallVec<[Range<u64>; 4]> = smallvec::SmallVec::new();
        let mut raw_write_spans_complete = false;
        if let Some(ranges) = program.raw_write_ranges_if_sealed() {
            raw_write_spans_complete = true;
            for range in ranges {
                if range.is_empty() {
                    continue;
                }
                program_has_raw_writes = true;
                if raw_write_spans.len() < MAX_PROGRAM_RAW_WRITE_SPANS {
                    raw_write_spans.push(range);
                } else {
                    raw_write_spans_complete = false;
                    raw_write_spans.clear();
                    break;
                }
            }
        }
        let raw_summary = ProgramRawSummary {
            raw_buckets: program_raw_buckets,
            raw_chunks: program_raw_chunks,
            raw_pools: program_raw_pools,
            raw_pools_complete: program_raw_pools_complete,
            has_raw_writes: program_has_raw_writes,
            raw_envelope: (program_min_addr < program_max_addr)
                .then_some(program_min_addr..program_max_addr),
            raw_spans: program_raw_spans,
            raw_spans_complete: program_raw_spans_complete,
            raw_write_spans,
            raw_write_spans_complete,
            clean_accepted_gen: AtomicU64::new(0),
            has_any_selection,
            all_selections_preselected: !has_any_selection,
            preselected_mapping_revision: AtomicU64::new(0),
            preselected_image_epoch: AtomicU64::new(0),
            preselected_mapping: MappingProof::default(),
            preselected_missing_surfaces: Box::default(),
            preselected_words: Box::default(),
            preselected_strided: Box::default(),
            preselected_binding_points: smallvec::SmallVec::new(),
            has_cpu_image_inputs: false,
            has_raw_producers,
            all_writers_proved,
            intra_raw_image_disjoint: true,
            intra_write_read_image_disjoint: true,
            unique_read_effects: Box::default(),
            unique_write_effects: smallvec::SmallVec::new(),
            unique_write_geometries: smallvec::SmallVec::new(),
            all_reads_ready_owner: AtomicU64::new(0),
            all_reads_ready_epoch: AtomicU64::new(0),
            all_writers_covered_epoch: AtomicU64::new(0),
        };
        let mut alias_points = AliasPoints {
            points: rows,
            writers: OnceLock::new(),
            selectors,
            raw_summary,
        };
        if preselect && selectors {
            for point in &alias_points.points {
                if point.selection {
                    point.preselect(pools, images, program, &alias_points, image_epoch);
                }
            }
        }
        alias_points.populate_summary(preselect || !has_any_selection);
        AliasGeometryPlan {
            points: alias_points,
            mapping: MappingProof::join(metadata.mappings),
            missing: metadata.missing,
            missing_surfaces: missing_surfaces.into_boxed_slice(),
        }
    }

    /// Summarize exact read/write effects across the whole chunk. When every
    /// selection point has a `whole_program_safe` worker-built `Preselected`,
    /// aggregate its deduplicated selector words, strided spans, and exact
    /// selected effects so `append_plan` can bypass the per-point loop in O(1).
    fn populate_summary(&mut self, preselected_possible: bool) {
        let mut has_cpu_image_inputs = false;
        let mut seen_read_effects: smallvec::SmallVec<[usize; 16]> = smallvec::SmallVec::new();
        let mut seen_read_set: Option<platform::fast_hash::FastHashSet<usize>> = None;
        let mut unique_read_effects: Vec<Arc<rows::Effect>> = Vec::new();
        let mut seen_write_effects: smallvec::SmallVec<[usize; 4]> = smallvec::SmallVec::new();
        let mut unique_write_effects: smallvec::SmallVec<[Arc<rows::Effect>; 4]> =
            smallvec::SmallVec::new();
        let mut seen_write_geoms: smallvec::SmallVec<[usize; 4]> = smallvec::SmallVec::new();
        let mut unique_write_geometries: smallvec::SmallVec<[Arc<AliasGeometry>; 4]> =
            smallvec::SmallVec::new();
        let mut all_selections_preselected = preselected_possible;
        let mut preselected_mapping_revision = u64::MAX;
        let mut preselected_image_epoch = u64::MAX;
        let mut preselected_epoch_set = false;
        let mut preselected_mappings: Vec<MappingProof> = Vec::new();
        let mut preselected_missing_surfaces: Vec<u64> = Vec::new();
        let mut preselected_words: Vec<(u64, u32)> = Vec::new();
        let mut preselected_strided: Vec<(u64, u32, u64)> = Vec::new();
        let mut preselected_binding_points: smallvec::SmallVec<[usize; 8]> =
            smallvec::SmallVec::new();
        if all_selections_preselected {
            let mut record_effect = |effect: &Arc<rows::Effect>| {
                if !effect.cpu_inputs.is_empty() {
                    has_cpu_image_inputs = true;
                }
                let ptr = Arc::as_ptr(effect) as usize;
                let group = rows::Group::new(effect);
                if group.read_only() {
                    let is_new = if let Some(set) = seen_read_set.as_mut() {
                        set.insert(ptr)
                    } else if seen_read_effects.contains(&ptr) {
                        false
                    } else if seen_read_effects.len() < 16 {
                        seen_read_effects.push(ptr);
                        true
                    } else {
                        let mut set = platform::fast_hash::FastHashSet::default();
                        set.reserve(32);
                        for &old in &seen_read_effects {
                            set.insert(old);
                        }
                        set.insert(ptr);
                        seen_read_set = Some(set);
                        true
                    };
                    if is_new {
                        unique_read_effects.push(effect.clone());
                    }
                } else if !seen_write_effects.contains(&ptr) {
                    seen_write_effects.push(ptr);
                    unique_write_effects.push(effect.clone());
                    for access in group.writes() {
                        let gptr = Arc::as_ptr(&access.image.geometry) as usize;
                        if !seen_write_geoms.contains(&gptr) {
                            seen_write_geoms.push(gptr);
                            unique_write_geometries.push(access.image.geometry.clone());
                        }
                    }
                }
            };
            let mut last_word: Option<(u64, u32)> = None;
            for (pt_idx, point) in self.points.iter_mut().enumerate() {
                if !point.selection {
                    point.visit_effect_arcs(None, &mut record_effect);
                    continue;
                }
                let Ok(slot) = point.preselected.get_mut() else {
                    all_selections_preselected = false;
                    break;
                };
                let Some(pre) = slot.as_ref() else {
                    all_selections_preselected = false;
                    break;
                };
                if !pre.whole_program_safe {
                    all_selections_preselected = false;
                    break;
                }
                let rev = pre.mapping_revision.load(Ordering::Relaxed);
                let ep = pre.image_epoch.load(Ordering::Relaxed);
                preselected_mapping_revision = preselected_mapping_revision.min(rev);
                preselected_image_epoch = preselected_image_epoch.min(ep);
                preselected_epoch_set = true;
                if pre.mapping.has_dependencies() {
                    preselected_mappings.push(pre.mapping.clone());
                }
                if !pre.missing_surfaces.is_empty() {
                    preselected_missing_surfaces.extend_from_slice(&pre.missing_surfaces);
                }
                for &(bda, word) in &pre.words {
                    if let Some((prev_bda, prev_word)) = last_word
                        && prev_bda == bda
                    {
                        if prev_word != word {
                            all_selections_preselected = false;
                            break;
                        }
                        continue;
                    }
                    last_word = Some((bda, word));
                    preselected_words.push((bda, word));
                }
                if !all_selections_preselected {
                    break;
                }
                if !pre.strided.is_empty() {
                    preselected_strided.extend_from_slice(&pre.strided);
                }
                if pre.ordered_slots.is_some() {
                    preselected_binding_points.push(pt_idx);
                }
                let groups = pre.groups.clone();
                point.visit_effect_arcs(Some(&groups), &mut record_effect);
            }
            if all_selections_preselected && preselected_words.len() > 1 {
                preselected_words.sort_unstable_by_key(|&(bda, _)| bda);
                let mut out = 1usize;
                for i in 1..preselected_words.len() {
                    let (bda, word) = preselected_words[i];
                    let (prev_bda, prev_word) = preselected_words[out - 1];
                    if bda == prev_bda {
                        if word != prev_word {
                            all_selections_preselected = false;
                            break;
                        }
                    } else {
                        preselected_words[out] = (bda, word);
                        out += 1;
                    }
                }
                preselected_words.truncate(out);
            }
            if all_selections_preselected && preselected_strided.len() > 1 {
                preselected_strided.sort_unstable();
                preselected_strided.dedup();
            }
        }
        if !all_selections_preselected {
            // Still populate `unique_write_geometries` for `preserves_gated_writes`;
            // writers are fixed regardless of sampled-texture selection.
            has_cpu_image_inputs = false;
            unique_read_effects.clear();
            unique_write_effects.clear();
            preselected_mappings.clear();
            preselected_missing_surfaces.clear();
            preselected_words.clear();
            preselected_strided.clear();
            preselected_binding_points.clear();
            seen_write_geoms.clear();
            unique_write_geometries.clear();
            for point in &self.points {
                point.visit_groups(None, |group| {
                    if group.read_only() {
                        return;
                    }
                    for access in group.writes() {
                        let gptr = Arc::as_ptr(&access.image.geometry) as usize;
                        if !seen_write_geoms.contains(&gptr) {
                            seen_write_geoms.push(gptr);
                            unique_write_geometries.push(access.image.geometry.clone());
                        }
                    }
                });
            }
        } else {
            preselected_missing_surfaces.sort_unstable();
            preselected_missing_surfaces.dedup();
        }
        let summary = &mut self.raw_summary;
        summary.all_selections_preselected = all_selections_preselected;
        summary.preselected_mapping_revision.store(
            if preselected_epoch_set {
                preselected_mapping_revision
            } else {
                0
            },
            Ordering::Relaxed,
        );
        summary.preselected_image_epoch.store(
            if preselected_epoch_set {
                preselected_image_epoch
            } else {
                0
            },
            Ordering::Relaxed,
        );
        summary.preselected_mapping = MappingProof::join(preselected_mappings);
        summary.preselected_missing_surfaces = preselected_missing_surfaces.into_boxed_slice();
        summary.preselected_words = preselected_words.into_boxed_slice();
        summary.preselected_strided = preselected_strided.into_boxed_slice();
        summary.preselected_binding_points = preselected_binding_points;
        summary.has_cpu_image_inputs = has_cpu_image_inputs;
        summary.unique_read_effects = unique_read_effects.into_boxed_slice();
        summary.unique_write_effects = unique_write_effects;
        summary.unique_write_geometries = unique_write_geometries;
        if all_selections_preselected {
            let mut raw_image_disjoint = summary
                .unique_write_geometries
                .iter()
                .all(|geom| !summary.overlaps_any(&geom.ranges));
            if raw_image_disjoint && summary.has_raw_writes {
                if !summary.raw_write_spans_complete {
                    raw_image_disjoint = false;
                } else if let (Some(rw_first), Some(rw_last)) = (
                    summary.raw_write_spans.first(),
                    summary.raw_write_spans.last(),
                ) {
                    let rw_env = rw_first.start..rw_last.end;
                    let rw_spans = summary.raw_write_spans.as_slice();
                    'rw: for eff in summary
                        .unique_read_effects
                        .iter()
                        .chain(summary.unique_write_effects.iter())
                    {
                        if !overlap(&eff.bounds, &rw_env) {
                            continue;
                        }
                        for access in rows::Group::new(eff).all() {
                            let a_bounds = replicas::bounds(&access.image);
                            if !overlap(&a_bounds, &rw_env) {
                                continue;
                            }
                            let pos = if rw_spans.len() <= 8 {
                                let mut p = 0;
                                while p < rw_spans.len() && rw_spans[p].end <= a_bounds.start {
                                    p += 1;
                                }
                                p
                            } else {
                                rw_spans.partition_point(|r| r.end <= a_bounds.start)
                            };
                            for r in &rw_spans[pos..] {
                                if r.start >= a_bounds.end {
                                    break;
                                }
                                if replicas::geometry_intersects(&access.image.geometry, r) {
                                    raw_image_disjoint = false;
                                    break 'rw;
                                }
                            }
                        }
                    }
                }
            }
            summary.intra_raw_image_disjoint = raw_image_disjoint;
            if !summary.unique_write_geometries.is_empty() {
                let mut wr_disjoint = true;
                'wr: for w_geom in &summary.unique_write_geometries {
                    let (Some(w_first), Some(w_last)) =
                        (w_geom.ranges.first(), w_geom.ranges.last())
                    else {
                        continue;
                    };
                    let w_bounds = w_first.start..w_last.end;
                    for r_eff in summary.unique_read_effects.iter() {
                        if !overlap(&w_bounds, &r_eff.bounds) {
                            continue;
                        }
                        for access in rows::Group::new(r_eff).all() {
                            let r_bounds = replicas::bounds(&access.image);
                            if overlap(&w_bounds, &r_bounds)
                                && w_geom.ranges.iter().any(|r| {
                                    replicas::geometry_intersects(&access.image.geometry, r)
                                })
                            {
                                wr_disjoint = false;
                                break 'wr;
                            }
                        }
                    }
                    for w_eff in summary.unique_write_effects.iter() {
                        if !overlap(&w_bounds, &w_eff.bounds) {
                            continue;
                        }
                        for access in rows::Group::new(w_eff).all() {
                            if !access.read || Arc::ptr_eq(&access.image.geometry, w_geom) {
                                continue;
                            }
                            let r_bounds = replicas::bounds(&access.image);
                            if overlap(&w_bounds, &r_bounds)
                                && w_geom.ranges.iter().any(|r| {
                                    replicas::geometry_intersects(&access.image.geometry, r)
                                })
                            {
                                wr_disjoint = false;
                                break 'wr;
                            }
                        }
                    }
                }
                summary.intra_write_read_image_disjoint = wr_disjoint;
            }
        }
    }
}

pub(in crate::graphics::guest_memory) struct AliasGeometryPlan {
    pub points: AliasPoints,
    pub missing: bool,
    pub missing_surfaces: Box<[u64]>,
    pub mapping: MappingProof,
}

pub(super) struct PointMetadata {
    source_point: usize,
    images: Option<Arc<rows::Effect>>,
    materials: Vec<Bound>,
    writers_complete: bool,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct AliasMetadata {
    points: Vec<PointMetadata>,
    mappings: Vec<MappingProof>,
    missing: bool,
    missing_surfaces: Vec<u64>,
}

/// Single-pass launch raw chunk, pool, and span collector.
/// Uses precomputed `visit_launch_guest_chunks` + `visit_launch_pool_serials`
/// directly and avoids `visit_launch_pool_spans` completely whenever the launch
/// envelope fits within 2 MiB (or `program_raw_spans` has already overflowed).
/// For huge envelopes (> 2 MiB), runs at most one `visit_launch_pool_spans` pass
/// and never retries or falls back to `physical.iter()` when `chunks_resolved`.
#[allow(clippy::too_many_arguments)]
fn collect_launch_raw_footprint(
    physical: &nvn::PhysicalAccesses,
    env: &Range<u64>,
    pool_phys: &[(u64, u64, u64)],
    last_pool: &mut (u64, u64, u64),
    raw_chunks: &mut planes::ImageChunkMap,
    raw_pools: &mut planes::PoolSet,
    raw_pools_complete: &mut bool,
    program_raw_spans: &mut smallvec::SmallVec<[Range<u64>; 8]>,
    program_raw_spans_complete: &mut bool,
) {
    let mut pools_resolved = physical.visit_launch_pool_serials(|serial| {
        raw_pools.insert(serial);
        true
    });
    if !pools_resolved {
        raw_pools.clear();
        if let Some(serial) = lookup_pool(pool_phys, last_pool, env.start, env.end) {
            raw_pools.insert(serial);
            pools_resolved = true;
        }
    }

    let chunks_resolved = physical.visit_launch_guest_chunks(|seg, bits| {
        raw_chunks.or_seg(seg, bits);
        true
    });

    if chunks_resolved && pools_resolved {
        if !*program_raw_spans_complete {
            return;
        }
        if env.end.saturating_sub(env.start) <= SPLIT_THRESHOLD {
            record_program_raw_span(
                program_raw_spans,
                program_raw_spans_complete,
                env.start,
                env.end,
            );
            return;
        }
        let mut rejected_env: Option<(u64, u64)> = None;
        let ok = physical.visit_launch_pool_spans(|start, end| {
            if !*program_raw_spans_complete {
                return true;
            }
            let len = end.saturating_sub(start);
            if len > SPLIT_THRESHOLD
                && !rejected_env
                    .is_some_and(|(rs, re)| rs <= start && end <= re && (start, end) != (rs, re))
            {
                rejected_env = Some((start, end));
                return false;
            }
            record_program_raw_span(program_raw_spans, program_raw_spans_complete, start, end);
            true
        });
        if !ok {
            *program_raw_spans_complete = false;
            program_raw_spans.clear();
        }
        return;
    }

    if chunks_resolved {
        raw_pools.clear();
        let ok = physical.visit_launch_pool_spans(|start, end| {
            let Some(serial) = lookup_pool(pool_phys, last_pool, start, end) else {
                return false;
            };
            raw_pools.insert(serial);
            if *program_raw_spans_complete {
                if end.saturating_sub(start) > SPLIT_THRESHOLD {
                    *program_raw_spans_complete = false;
                    program_raw_spans.clear();
                } else {
                    record_program_raw_span(
                        program_raw_spans,
                        program_raw_spans_complete,
                        start,
                        end,
                    );
                }
            }
            true
        });
        if !ok {
            raw_pools.clear();
            *raw_pools_complete = false;
            *program_raw_spans_complete = false;
            program_raw_spans.clear();
        }
        return;
    }

    raw_chunks.clear();
    if !pools_resolved {
        raw_pools.clear();
        *raw_pools_complete = true;
    }
    for access in physical.iter() {
        if access.size == 0 {
            continue;
        }
        let start = access.address;
        let end = start.saturating_add(access.size);
        raw_chunks.mark_range(start, end);
        if *program_raw_spans_complete {
            record_program_raw_span(program_raw_spans, program_raw_spans_complete, start, end);
        }
        if !pools_resolved && *raw_pools_complete {
            if let Some(serial) = lookup_pool(pool_phys, last_pool, start, end) {
                raw_pools.insert(serial);
            } else {
                *raw_pools_complete = false;
            }
        }
    }
}

#[inline]
fn lookup_pool(
    pool_phys: &[(u64, u64, u64)],
    last_pool: &mut (u64, u64, u64),
    start: u64,
    end: u64,
) -> Option<u64> {
    if last_pool.0 < last_pool.1 && last_pool.0 <= start && end <= last_pool.1 {
        Some(last_pool.2)
    } else {
        find_pool_entry(pool_phys, start, end).map(|entry| {
            *last_pool = entry;
            entry.2
        })
    }
}

#[inline]
fn find_pool_entry(pool_phys: &[(u64, u64, u64)], start: u64, end: u64) -> Option<(u64, u64, u64)> {
    if pool_phys.is_empty() || start >= end {
        return None;
    }
    let pos = pool_phys.partition_point(|&(_, e, _)| e <= start);
    let &entry = pool_phys.get(pos)?;
    (entry.0 <= start && end <= entry.1).then_some(entry)
}

impl Entries {
    /// Collect only registry-owned image/material metadata under the `Entries` lock.
    /// Pool classification, `WriterProof`, and `preselect` run afterward lock-free.
    pub(in crate::graphics::guest_memory) fn collect_alias_metadata(
        &mut self,
        pools: GeometryPools<'_>,
        program: &nvn::Program,
    ) -> Result<AliasMetadata, BootFault> {
        let n_points = program.access_points().len();
        let mut points = Vec::with_capacity(n_points);
        let mut mappings = Vec::with_capacity(n_points);
        let mut missing = false;
        let mut missing_surfaces = Vec::new();
        for (source_point, point) in program.access_points().iter().enumerate() {
            let mut writers_complete = true;
            let images = if let Some(effects) = point.images() {
                let product = self.effect_rows(pools, effects, false)?;
                mappings.push(product.mapping);
                writers_complete &= !product.missing_writer;
                missing |= product.missing;
                if !product.missing_surfaces.is_empty() {
                    missing_surfaces.extend_from_slice(&product.missing_surfaces);
                }
                Some(product.effect)
            } else {
                None
            };
            let mut materials = Vec::new();
            for dir in point
                .materials()
                .iter()
                .flatten()
                .filter(|dir| dir.texture_accesses().len() != 0 || dir.ordered_count() != 0)
            {
                let product = self.material(pools, dir)?;
                mappings.push(product.mapping);
                missing |= product.missing;
                if !product.missing_surfaces.is_empty() {
                    missing_surfaces.extend_from_slice(&product.missing_surfaces);
                }
                writers_complete &= !product.missing_writer;
                if !product.effects.is_empty() || dir.ordered_count() != 0 {
                    let qualifier = point
                        .qualifiers()
                        .iter()
                        .find(|q| q.material() == dir.identity())
                        .filter(|_| {
                            point
                                .materials()
                                .iter()
                                .flatten()
                                .filter(|m| m.identity() == dir.identity())
                                .count()
                                == 1
                        })
                        .cloned();
                    materials.push(Bound {
                        material: dir.clone(),
                        effects: product.effects,
                        read_cache: product.read_cache,
                        qualifier,
                    });
                }
            }
            if images.is_some() || !materials.is_empty() || !writers_complete {
                points.push(PointMetadata {
                    source_point,
                    images,
                    materials,
                    writers_complete,
                });
            }
        }
        Ok(AliasMetadata {
            points,
            mappings,
            missing,
            missing_surfaces,
        })
    }
    pub(super) fn collect_use(
        &mut self,
        pools: &Index,
        texture: &nvn::TextureAccess,
        images: &mut Vec<Access>,
    ) -> Result<bool, BootFault> {
        Ok(self
            .collect_existing(pools, texture.into(), images)?
            .is_some_and(|(mapped, _)| mapped))
    }

    pub(super) fn collect_existing(
        &mut self,
        pools: &Index,
        texture: nvn::TextureAccessRef<'_>,
        images: &mut Vec<Access>,
    ) -> Result<Option<(bool, MappingProof)>, BootFault> {
        let Some(owner) = self.owners.get_mut(&texture.surface.identity()) else {
            return Ok(None);
        };
        let virtual_owner = owner.pool.is_virtual();
        for geometry in owner.alias_geometry(pools, texture.region)? {
            images.push(Access {
                image: Image {
                    surface: texture.surface.clone(),
                    geometry: geometry.clone(),
                },
                read: texture.read || (texture.write && !texture.overwrite),
                write: texture.write,
            });
        }
        Ok(Some((virtual_owner, owner.mapping.proof())))
    }
}
