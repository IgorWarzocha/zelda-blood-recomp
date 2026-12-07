use super::super::pool::{GeometryPools, Pools};
use super::*;
use platform::fast_hash::FastHashMap;
use std::{
    collections::HashSet,
    sync::{
        Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

mod buffers {
    //! Immutable CPU projection of one sealed native source. Image installations
    //! and mapping changes retain this owner instead of rebuilding buffer inputs.
    use super::*;

    pub(super) struct Buffers {
        pub reads: Reads,
        pub writes: Arc<[CpuSpan]>,
        pub pools: Vec<u64>,
    }

    impl Buffers {
        pub fn new(
            pools: &crate::graphics::guest_memory::pool::Index,
            inputs: &nvn::CpuInputs,
        ) -> Result<Self, BootFault> {
            // Receipts are in original caller order, including on a fault.
            let owners: Vec<_> = inputs
                .owners()
                .iter()
                .map(|receipt| pools.cpu_projection_owner(receipt))
                .collect::<Result<_, _>>()?;
            let reads = inputs
                .reads()
                .iter()
                .map(|span| (owners[span.pool].clone(), span.range.clone()))
                .collect();
            let writes = inputs
                .writes()
                .iter()
                .map(|span| CpuSpan {
                    pool: owners[span.pool].clone(),
                    range: span.range.clone(),
                })
                .collect();
            Ok(Self {
                reads,
                writes,
                pools: owners.iter().map(|pool| pool.serial).collect(),
            })
        }

        pub fn with_image_writes(&self, mut images: Writes) -> Arc<[CpuSpan]> {
            if images.is_empty() {
                return self.writes.clone();
            }
            images.extend(self.writes.iter().map(|write| CpuSpan {
                pool: write.pool.clone(),
                range: write.range.clone(),
            }));
            // This union depends on the changed image footprint. Preserve the
            // exact non-overlapping writer set used by conditional preservation.
            coalesce(&mut images);
            images.into()
        }
    }
}
mod gate;
mod inputs;
mod issue;
mod planes;
mod preservation;
pub(in crate::graphics) use gate::{BoundGate, IssuePreparation};
pub(super) use inputs::IssueInputs;
pub(in crate::graphics) use issue::PreparedIssue;

mod projection;
pub(in crate::graphics) use projection::{IssuePlan, PlanProjection};

type Reads = Vec<(Arc<Pool>, Range<u64>)>;
type Writes = Vec<CpuSpan>;
type ImageWrites = BTreeMap<u64, Vec<ImagePage>>;

struct Plan {
    lifetime: Weak<dyn Send + Sync>,
    buffers: Arc<buffers::Buffers>,
    writes: Arc<[CpuSpan]>,
    image_raw_writes: Arc<[CpuSpan]>,
    /// Pre-partitioned non-direct-coherent buffer writes grouped by pool, sorted & disjoint.
    shadow_buffer_writes: Box<[(Arc<Pool>, Box<[Range<u64>]>)]>,
    /// Pre-partitioned direct-coherent buffer writes, sorted & coalesced.
    direct_buffer_writes: Box<[CpuSpan]>,
    /// Pre-grouped `image_raw_writes` by pool, sorted & disjoint.
    grouped_image_raw_writes: Box<[(Arc<Pool>, Box<[Range<u64>]>)]>,
    /// Precomputed physical ranges for direct-coherent `image_raw_writes` + `images` parts.
    direct_image_phys_shadows: Box<[Range<u64>]>,
    has_any_writes: bool,
    images: ImageWrites,
    aliases: residency::AliasPoints,
    map_revision: Option<AtomicU64>,
    mapping: residency::MappingProof,
    image_epoch: AtomicU64,
    stale: AtomicBool,
    missing_image: bool,
    missing_surfaces: Box<[u64]>,
    pools: Vec<u64>,
}

#[derive(Default)]
pub(super) struct Plans {
    entries: FastHashMap<u64, Arc<Plan>>,
    inserted: u64,
}

impl Plans {
    pub(super) fn retire(&mut self, serial: u64) {
        self.entries
            .retain(|_, p| !p.pools.contains(&serial) && !p.buffers.pools.contains(&serial));
    }

    pub(super) fn retire_images(&mut self, surfaces: &HashSet<u64>) {
        if !surfaces.is_empty() {
            self.entries
                .retain(|_, p| !p.aliases.iter().any(|point| point.touches(surfaces)));
        }
    }

    fn select(
        &mut self,
        pools: &Pools,
        images: &residency::Registry,
        program: &nvn::Program,
        inputs: &nvn::CpuInputs,
    ) -> Result<Arc<Plan>, BootFault> {
        let (key, lifetime) = program.source_lifetime_key();
        let revision = pools.descriptor_map_revision();
        if let Some(plan) = self.entries.get(&key)
            && plan.requalify(revision, images).is_some()
        {
            return Ok(plan.clone());
        }
        let image_epoch = images.install_epoch();
        let buffers = if let Some(previous) = self.entries.get(&key) {
            previous.buffers.clone()
        } else if let Some(previous) = program.client_plan::<Plan>() {
            previous.buffers.clone()
        } else {
            Arc::new(buffers::Buffers::new(pools, inputs)?)
        };
        let plan = Plan::build(
            pools.geometry(),
            images,
            program,
            buffers,
            lifetime,
            image_epoch,
            false,
        )?;
        if !program.set_client_plan(plan.clone()) {
            self.inserted = self.inserted.wrapping_add(1);
            if self.inserted % 2048 == 0 {
                self.entries.retain(|_, p| p.lifetime.strong_count() != 0);
            }
            self.entries.insert(key, plan.clone());
        }
        Ok(plan)
    }
}

impl Plan {
    fn requalify(&self, revision: u64, images: &residency::Registry) -> Option<bool> {
        if self.stale.load(Ordering::Relaxed) {
            return None;
        }
        let image_epoch = images.install_epoch();
        let changed_map = self
            .map_revision
            .as_ref()
            .filter(|known| known.load(Ordering::Relaxed) != revision);
        let prev_epoch = self.image_epoch.load(Ordering::Relaxed);
        let changed_images = prev_epoch != image_epoch;
        let changed = changed_images || changed_map.is_some();
        if changed_images
            && self.missing_image
            && images.any_installed_since(prev_epoch, image_epoch, &self.missing_surfaces)
        {
            self.stale.store(true, Ordering::Relaxed);
            return None;
        }
        if changed && !self.mapping.current() {
            self.stale.store(true, Ordering::Relaxed);
            return None;
        }
        if let Some(known) = changed_map {
            known.store(revision, Ordering::Relaxed);
        }
        if changed_images {
            self.image_epoch.store(image_epoch, Ordering::Relaxed);
        }
        Some(changed)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        pools: GeometryPools<'_>,
        images: &residency::Registry,
        program: &nvn::Program,
        buffers: Arc<buffers::Buffers>,
        lifetime: Weak<dyn Send + Sync>,
        image_epoch: u64,
        preselect: bool,
    ) -> Result<Arc<Self>, BootFault> {
        let mut plan = Self {
            lifetime,
            buffers,
            writes: Arc::default(),
            image_raw_writes: Arc::default(),
            shadow_buffer_writes: Box::default(),
            direct_buffer_writes: Box::default(),
            grouped_image_raw_writes: Box::default(),
            direct_image_phys_shadows: Box::default(),
            has_any_writes: false,
            images: BTreeMap::new(),
            aliases: Default::default(),
            map_revision: None,
            mapping: residency::MappingProof::default(),
            image_epoch: AtomicU64::new(image_epoch),
            stale: AtomicBool::new(false),
            missing_image: false,
            missing_surfaces: Box::default(),
            pools: Vec::new(),
        };
        let mut image_writes = Vec::new();
        let has_tex_writes = !program.texture_writes().is_empty();
        let needs_alias_entries = residency::AliasPoints::needs_image_entries(program);
        let (writes_mapping, alias_meta) = if has_tex_writes || needs_alias_entries {
            let mut entries = images.entries()?;
            let writes_mapping = if has_tex_writes {
                entries.collect_writer_pools(program, &mut plan.pools)?;
                entries.append_writes(pools.index, program, &mut plan.images, &mut image_writes)?
            } else {
                residency::MappingProof::default()
            };
            let alias_meta = if needs_alias_entries {
                entries.collect_alias_metadata(pools, program)?
            } else {
                Default::default()
            };
            // Drop the global `images.entries()` mutex immediately before physical
            // pool classification, WriterProof::admit, and selector preselection.
            drop(entries);
            (writes_mapping, alias_meta)
        } else {
            (residency::MappingProof::default(), Default::default())
        };
        let aliases = residency::AliasPoints::finalize(
            pools,
            images,
            program,
            alias_meta,
            image_epoch,
            preselect,
        );
        plan.aliases = aliases.points;
        plan.missing_image = aliases.missing;
        plan.missing_surfaces = aliases.missing_surfaces;
        plan.mapping = residency::MappingProof::join([writes_mapping, aliases.mapping]);
        plan.map_revision = plan
            .mapping
            .has_dependencies()
            .then(|| AtomicU64::new(pools.revision));
        coalesce(&mut image_writes);
        plan.image_raw_writes = Arc::from(image_writes.as_slice());
        // Pre-partition buffer writes and group image_raw_writes on the worker so
        // `IssueInputs::admit_body` and `submit_captured_on` do zero pool-lookup or
        // grouping work serially on `nvn-queue-progr`.
        let mut shadow_bufs: Vec<CpuSpan> = Vec::new();
        let mut direct_bufs: Vec<CpuSpan> = Vec::new();
        for write in plan.buffers.writes.iter() {
            if write.pool.is_direct_coherent() {
                direct_bufs.push(write.clone());
            } else {
                shadow_bufs.push(write.clone());
            }
        }
        coalesce(&mut direct_bufs);
        plan.direct_buffer_writes = direct_bufs.into_boxed_slice();
        plan.shadow_buffer_writes = group_spans_by_pool(&mut shadow_bufs);
        let mut direct_image_phys: Vec<Range<u64>> = Vec::new();
        for write in &image_writes {
            if write.pool.is_direct_coherent()
                && let Some(phys) = write.pool.cpu_physical_range(&write.range)
            {
                direct_image_phys.push(phys);
            }
        }
        for row in plan.images.values() {
            for image in row {
                for part in &*image.parts {
                    if let Some(pool) = pools
                        .index
                        .find(part.cpu.start, part.cpu.end - part.cpu.start)
                        && pool.is_direct_coherent()
                        && let Some(phys) = pool.cpu_physical_range(&part.cpu)
                    {
                        direct_image_phys.push(phys);
                    }
                }
            }
        }
        coalesce_ranges(&mut direct_image_phys);
        plan.direct_image_phys_shadows = direct_image_phys.into_boxed_slice();
        plan.grouped_image_raw_writes = group_spans_by_pool(&mut image_writes.clone());
        plan.has_any_writes = !plan.shadow_buffer_writes.is_empty()
            || !plan.direct_buffer_writes.is_empty()
            || !plan.grouped_image_raw_writes.is_empty()
            || !plan.images.is_empty();
        plan.writes = plan.buffers.with_image_writes(image_writes);
        plan.pools.sort_unstable();
        plan.pools.dedup();
        Ok(Arc::new(plan))
    }

    #[allow(clippy::too_many_arguments)]
    fn derive_cpu_skips(
        original_plan: &Plan,
        pools: GeometryPools<'_>,
        images: &residency::Registry,
        original: &nvn::Program,
        filtered: &nvn::Program,
        inputs: &nvn::CpuInputs,
        lifetime: Weak<dyn Send + Sync>,
        skips: &[Range<usize>],
    ) -> Result<Option<Arc<Self>>, BootFault> {
        let Some(aliases) = original_plan
            .aliases
            .derive_cpu_skips(original, filtered, skips)
        else {
            return Ok(None);
        };
        let buffers = Arc::new(buffers::Buffers::new(pools.index, inputs)?);
        let mut shadow_bufs: Vec<CpuSpan> = Vec::new();
        let mut direct_bufs: Vec<CpuSpan> = Vec::new();
        for write in buffers.writes.iter() {
            if write.pool.is_direct_coherent() {
                direct_bufs.push(write.clone());
            } else {
                shadow_bufs.push(write.clone());
            }
        }
        coalesce(&mut direct_bufs);
        let direct_buffer_writes = direct_bufs.into_boxed_slice();
        let shadow_buffer_writes = group_spans_by_pool(&mut shadow_bufs);

        let filtered_tex_writes = filtered.texture_writes();
        let (
            plan_images,
            image_raw_writes,
            grouped_image_raw_writes,
            direct_image_phys_shadows,
            writes,
            plan_pools,
            mapping,
        ) = if filtered_tex_writes.is_empty() {
            let writes = buffers.writes.clone();
            (
                BTreeMap::new(),
                Arc::default(),
                Box::default(),
                Box::default(),
                writes,
                Vec::new(),
                original_plan.mapping.clone(),
            )
        } else if same_texture_writes(original.texture_writes(), filtered_tex_writes) {
            let writes = if buffers.writes.is_empty() {
                original_plan.image_raw_writes.clone()
            } else {
                buffers.with_image_writes(original_plan.image_raw_writes.to_vec())
            };
            (
                original_plan.images.clone(),
                original_plan.image_raw_writes.clone(),
                original_plan.grouped_image_raw_writes.clone(),
                original_plan.direct_image_phys_shadows.clone(),
                writes,
                original_plan.pools.clone(),
                original_plan.mapping.clone(),
            )
        } else {
            let mut plan_images = BTreeMap::new();
            let mut image_writes = Vec::new();
            let mut plan_pools = Vec::new();
            let writes_mapping = {
                let mut entries = images.entries()?;
                entries.collect_writer_pools(filtered, &mut plan_pools)?;
                entries.append_writes(pools.index, filtered, &mut plan_images, &mut image_writes)?
            };
            coalesce(&mut image_writes);
            let image_raw_writes: Arc<[CpuSpan]> = Arc::from(image_writes.as_slice());
            let mut direct_image_phys: Vec<Range<u64>> = Vec::new();
            for write in &image_writes {
                if write.pool.is_direct_coherent()
                    && let Some(phys) = write.pool.cpu_physical_range(&write.range)
                {
                    direct_image_phys.push(phys);
                }
            }
            for row in plan_images.values() {
                for image in row {
                    for part in &*image.parts {
                        if let Some(pool) = pools
                            .index
                            .find(part.cpu.start, part.cpu.end - part.cpu.start)
                            && pool.is_direct_coherent()
                            && let Some(phys) = pool.cpu_physical_range(&part.cpu)
                        {
                            direct_image_phys.push(phys);
                        }
                    }
                }
            }
            coalesce_ranges(&mut direct_image_phys);
            let direct_image_phys_shadows = direct_image_phys.into_boxed_slice();
            let grouped_image_raw_writes = group_spans_by_pool(&mut image_writes.clone());
            let writes = if buffers.writes.is_empty() {
                image_raw_writes.clone()
            } else {
                buffers.with_image_writes(image_writes)
            };
            plan_pools.sort_unstable();
            plan_pools.dedup();
            let mapping =
                residency::MappingProof::join([writes_mapping, original_plan.mapping.clone()]);
            (
                plan_images,
                image_raw_writes,
                grouped_image_raw_writes,
                direct_image_phys_shadows,
                writes,
                plan_pools,
                mapping,
            )
        };

        let has_any_writes = !shadow_buffer_writes.is_empty()
            || !direct_buffer_writes.is_empty()
            || !grouped_image_raw_writes.is_empty()
            || !plan_images.is_empty();
        let map_revision = mapping
            .has_dependencies()
            .then(|| AtomicU64::new(pools.revision));
        Ok(Some(Arc::new(Self {
            lifetime,
            buffers,
            writes,
            image_raw_writes,
            shadow_buffer_writes,
            direct_buffer_writes,
            grouped_image_raw_writes,
            direct_image_phys_shadows,
            has_any_writes,
            images: plan_images,
            aliases,
            map_revision,
            mapping,
            image_epoch: AtomicU64::new(images.install_epoch()),
            stale: AtomicBool::new(false),
            missing_image: original_plan.missing_image,
            missing_surfaces: original_plan.missing_surfaces.clone(),
            pools: plan_pools,
        })))
    }
}

fn same_texture_writes(a: &[nvn::TextureAccess], b: &[nvn::TextureAccess]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| x.surface.identity() == y.surface.identity() && x.region == y.region)
}

fn group_spans_by_pool(spans: &mut Vec<CpuSpan>) -> Box<[(Arc<Pool>, Box<[Range<u64>]>)]> {
    if spans.is_empty() {
        return Box::default();
    }
    spans.sort_unstable_by_key(|s| (s.pool.serial, s.range.start));
    let mut groups: Vec<(Arc<Pool>, Box<[Range<u64>]>)> = Vec::new();
    let mut i = 0;
    while i < spans.len() {
        let serial = spans[i].pool.serial;
        let pool = spans[i].pool.clone();
        let mut ranges: Vec<Range<u64>> = Vec::new();
        while i < spans.len() && spans[i].pool.serial == serial {
            let r = spans[i].range.clone();
            if !r.is_empty() {
                if let Some(last) = ranges.last_mut()
                    && r.start <= last.end
                {
                    last.end = last.end.max(r.end);
                } else {
                    ranges.push(r);
                }
            }
            i += 1;
        }
        if !ranges.is_empty() {
            groups.push((pool, ranges.into_boxed_slice()));
        }
    }
    groups.into_boxed_slice()
}

fn coalesce_ranges(ranges: &mut Vec<Range<u64>>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out = 0usize;
    for i in 1..ranges.len() {
        if ranges[i].start <= ranges[out].end {
            ranges[out].end = ranges[out].end.max(ranges[i].end);
        } else {
            out += 1;
            ranges[out] = ranges[i].clone();
        }
    }
    ranges.truncate(out + 1);
}

fn coalesce(ranges: &mut Vec<CpuSpan>) {
    ranges.sort_unstable_by_key(|r| r.range.start);
    let mut out = 0;
    for i in 0..ranges.len() {
        if out > 0
            && ranges[out - 1].pool.serial == ranges[i].pool.serial
            && ranges[out - 1].range.end >= ranges[i].range.start
        {
            ranges[out - 1].range.end = ranges[out - 1].range.end.max(ranges[i].range.end);
        } else {
            ranges.swap(out, i);
            out += 1;
        }
    }
    ranges.truncate(out);
}
