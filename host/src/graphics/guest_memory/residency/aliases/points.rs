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

const MAX_PROGRAM_RAW_SPANS: usize = 16;
const RAW_SPAN_MERGE_GAP: u64 = 4096;

pub(super) struct ProgramRawSummary {
    pub raw_buckets: [u64; 4],
    pub raw_chunks: planes::ImageChunkMap,
    pub raw_pools: smallvec::SmallVec<[u64; 8]>,
    pub raw_pools_complete: bool,
    pub has_raw_writes: bool,
    pub raw_envelope: Option<Range<u64>>,
    /// Sorted, disjoint coalesced raw access spans across the whole program
    /// (valid when `raw_spans_complete` is true).
    pub raw_spans: smallvec::SmallVec<[Range<u64>; 8]>,
    pub raw_spans_complete: bool,
    /// Cached `accepted.current.image_insert_gen()` at which this program's raw
    /// spans were proven disjoint from all live accepted images (0 = uncached).
    pub clean_accepted_gen: AtomicU64,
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
            clean_accepted_gen: AtomicU64::new(self.clean_accepted_gen.load(Ordering::Relaxed)),
        }
    }
}

impl Default for ProgramRawSummary {
    fn default() -> Self {
        Self {
            raw_buckets: [0; 4],
            raw_chunks: planes::ImageChunkMap::default(),
            raw_pools: smallvec::SmallVec::new(),
            raw_pools_complete: true,
            has_raw_writes: false,
            raw_envelope: None,
            raw_spans: smallvec::SmallVec::new(),
            raw_spans_complete: true,
            clean_accepted_gen: AtomicU64::new(0),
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
        for r in ranges {
            let pos = self.raw_spans.partition_point(|s| s.end <= r.start);
            if let Some(s) = self.raw_spans.get(pos)
                && s.start < r.end
            {
                return true;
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
        let mut meta_iter = metadata.points.into_iter().peekable();
        let mut last_pool: (u64, u64, u64) = (0, 0, 0);
        let mut program_raw_buckets = [0u64; 4];
        let mut program_raw_chunks = planes::ImageChunkMap::default();
        let mut program_raw_pools: smallvec::SmallVec<[u64; 8]> = smallvec::SmallVec::new();
        let mut program_raw_pools_complete = true;
        let mut program_has_raw_writes = false;
        let mut program_min_addr = u64::MAX;
        let mut program_max_addr = 0u64;
        let mut program_raw_spans: smallvec::SmallVec<[Range<u64>; 8]> = smallvec::SmallVec::new();
        let mut program_raw_spans_complete = true;
        for (source_point, point) in access_points.iter().enumerate() {
            let (point_images, materials, writers_complete) = if meta_iter
                .peek()
                .is_some_and(|m| m.source_point == source_point)
            {
                let m = meta_iter.next().unwrap();
                (m.images, m.materials, m.writers_complete)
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
                let mut raw_pools: smallvec::SmallVec<[u64; 4]> = smallvec::SmallVec::new();
                let mut raw_chunks = planes::ImageChunkMap::default();
                let mut raw_pools_complete = true;
                let mut has_raw_writes = false;
                let mut min_addr = u64::MAX;
                let mut max_addr = 0u64;
                if !point.physical.is_empty() {
                    if let Some((envelope, buckets, writes)) = point.physical.launch_summary() {
                        has_raw_writes = writes;
                        program_raw_buckets = planes::buckets_or(program_raw_buckets, buckets);
                        if let Some(env) = envelope {
                            min_addr = env.start;
                            max_addr = env.end;
                            const SPLIT_THRESHOLD: u64 = 2 * 1024 * 1024;
                            let mut rejected_env: Option<(u64, u64)> = None;
                            let chunks_ok = point.physical.visit_launch_pool_spans(|start, end| {
                                let len = end.saturating_sub(start);
                                if len > SPLIT_THRESHOLD
                                    && !rejected_env.is_some_and(|(rs, re)| {
                                        rs <= start && end <= re && (start, end) != (rs, re)
                                    })
                                {
                                    rejected_env = Some((start, end));
                                    return false;
                                }
                                raw_chunks.mark_range(start, end);
                                true
                            });
                            if !chunks_ok {
                                raw_chunks.clear();
                                for access in point.physical.iter() {
                                    if access.size != 0 {
                                        let start = access.address;
                                        let end = start.saturating_add(access.size);
                                        raw_chunks.mark_range(start, end);
                                    }
                                }
                            }
                            if point.physical.visit_launch_pool_serials(|serial| {
                                if !raw_pools.contains(&serial) {
                                    raw_pools.push(serial);
                                }
                                true
                            }) {
                                // Fast path: pool serials came straight from GuestOrigin.
                            } else if let Some(serial) =
                                lookup_pool(pool_phys, &mut last_pool, env.start, env.end)
                            {
                                raw_pools.clear();
                                raw_pools.push(serial);
                            } else {
                                raw_pools.clear();
                                raw_pools_complete =
                                    point.physical.visit_launch_pool_spans(|start, end| {
                                        record_program_raw_span(
                                            &mut program_raw_spans,
                                            &mut program_raw_spans_complete,
                                            start,
                                            end,
                                        );
                                        if let Some(serial) =
                                            lookup_pool(pool_phys, &mut last_pool, start, end)
                                        {
                                            if !raw_pools.contains(&serial) {
                                                raw_pools.push(serial);
                                            }
                                            true
                                        } else {
                                            false
                                        }
                                    });
                            }
                            if program_raw_spans_complete && raw_pools_complete {
                                // Also populate tight per-group/per-operand spans when the fast
                                // pool-serial path bypassed `visit_launch_pool_spans` above.
                                if !point.physical.visit_launch_pool_spans(|start, end| {
                                    record_program_raw_span(
                                        &mut program_raw_spans,
                                        &mut program_raw_spans_complete,
                                        start,
                                        end,
                                    );
                                    program_raw_spans_complete
                                }) && program_raw_spans_complete
                                {
                                    record_program_raw_span(
                                        &mut program_raw_spans,
                                        &mut program_raw_spans_complete,
                                        env.start,
                                        env.end,
                                    );
                                }
                            }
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
                            program_raw_buckets = planes::buckets_or(
                                program_raw_buckets,
                                planes::range_buckets(start, end),
                            );
                            if access.write {
                                has_raw_writes = true;
                            }
                            if raw_pools_complete {
                                if let Some(serial) =
                                    lookup_pool(pool_phys, &mut last_pool, start, end)
                                {
                                    if !raw_pools.contains(&serial) {
                                        raw_pools.push(serial);
                                    }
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
                    for &serial in &raw_pools {
                        if !program_raw_pools.contains(&serial) {
                            program_raw_pools.push(serial);
                        }
                    }
                }
                let raw_envelope = (min_addr < max_addr).then_some(min_addr..max_addr);
                let mut derived = AliasPoint {
                    index: point.index,
                    source_point,
                    raw_writers: OnceLock::new(),
                    selection,
                    images: point_images,
                    materials,
                    writers: None,
                    selector_writers: OnceLock::new(),
                    raw_pools,
                    raw_chunks,
                    raw_pools_complete,
                    has_raw_writes,
                    raw_envelope,
                    preselected: std::sync::Mutex::new(None),
                };
                // Concrete writers are already retained in material rows.
                // Ordered/deferred linking can add only read-only sampled
                // views, and rejects an ordered writable descriptor. Prove
                // the full writer set once, before any optional selection.
                // A failed full proof is not a fault until the actual subset
                // reaches issue; keep that existing operation-time check.
                if writers_complete {
                    // Prove a superset, independent of current registration.
                    // The ordered cut still consumes only live guest bytes.
                    let mut writers: smallvec::SmallVec<[_; 8]> = smallvec::SmallVec::new();
                    derived.visit_groups(None, |group| writers.extend(group.writes()));
                    derived.writers = replicas::WriterProof::admit(
                        point.physical.potential_writers(),
                        writers.into_iter(),
                    );
                }
                rows.push(derived);
            }
        }
        let mut missing_surfaces = metadata.missing_surfaces;
        missing_surfaces.sort_unstable();
        missing_surfaces.dedup();
        let alias_points = AliasPoints {
            points: rows,
            writers: OnceLock::new(),
            selectors,
            raw_summary: ProgramRawSummary {
                raw_buckets: program_raw_buckets,
                raw_chunks: program_raw_chunks,
                raw_pools: program_raw_pools,
                raw_pools_complete: program_raw_pools_complete,
                has_raw_writes: program_has_raw_writes,
                raw_envelope: (program_min_addr < program_max_addr)
                    .then_some(program_min_addr..program_max_addr),
                raw_spans: program_raw_spans,
                raw_spans_complete: program_raw_spans_complete,
                clean_accepted_gen: AtomicU64::new(0),
            },
        };
        if preselect && selectors {
            for point in &alias_points.points {
                if point.selection {
                    point.preselect(pools, images, program, &alias_points, image_epoch);
                }
            }
        }
        AliasGeometryPlan {
            points: alias_points,
            mapping: MappingProof::join(metadata.mappings),
            missing: metadata.missing,
            missing_surfaces: missing_surfaces.into_boxed_slice(),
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
