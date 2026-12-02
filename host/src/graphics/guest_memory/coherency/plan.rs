use super::super::pool::{GeometryPools, Pools};
use super::*;
use platform::fast_hash::FastHashMap;
use std::{
    collections::HashSet,
    sync::{
        Weak,
        atomic::{AtomicU64, Ordering},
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
    linear_inputs: Vec<(nvn::Surface, Arc<residency::LinearInput>)>,
    writes: Arc<[CpuSpan]>,
    image_raw_writes: Arc<[CpuSpan]>,
    images: ImageWrites,
    aliases: residency::AliasPoints,
    map_revision: Option<AtomicU64>,
    mapping: residency::MappingProof,
    image_epoch: AtomicU64,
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
            return None;
        }
        if changed && !self.mapping.current() {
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
            linear_inputs: Vec::new(),
            writes: Arc::default(),
            image_raw_writes: Arc::default(),
            images: BTreeMap::new(),
            aliases: Default::default(),
            map_revision: None,
            mapping: residency::MappingProof::default(),
            image_epoch: AtomicU64::new(image_epoch),
            missing_image: false,
            missing_surfaces: Box::default(),
            pools: Vec::new(),
        };
        let mut image_writes = Vec::new();
        let has_tex_writes = !program.texture_writes().is_empty();
        let needs_alias_entries = residency::AliasPoints::needs_image_entries(program);
        let (writes_mapping, alias_meta) = if has_tex_writes || needs_alias_entries {
            let mut entries = images.entries()?;
            entries.collect_surfaces(
                program,
                has_tex_writes.then_some(&mut plan.pools),
                &mut plan.linear_inputs,
            )?;
            let writes_mapping = if has_tex_writes {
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
        plan.writes = plan.buffers.with_image_writes(image_writes);
        plan.pools.sort_unstable();
        plan.pools.dedup();
        Ok(Arc::new(plan))
    }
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
