use super::super::pool::{GeometryPools, Pools};
use super::*;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Weak,
        atomic::{AtomicU64, Ordering},
    },
};

mod buffers;
mod gate;
mod inputs;
mod issue;
mod planes;
mod preservation;
pub(in crate::graphics) use gate::{GateInputs, IssuePreparation};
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
    images: ImageWrites,
    aliases: residency::AliasPoints,
    map_revision: Option<AtomicU64>,
    mapping: residency::MappingProof,
    image_epoch: AtomicU64,
    missing_image: bool,
    pools: Vec<u64>,
}

#[derive(Default)]
pub(super) struct Plans {
    entries: HashMap<u64, Arc<Plan>>,
    inserted: u64,
    requests: u64,
    lends: u64,
    projection_rows: u64,
    buffer_lends: u64,
    mapping_lends: u64,
    mapping_fragments: u64,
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
        device: &nvn::Device,
        pools: &Pools,
        images: &residency::Registry,
        program: &nvn::Program,
    ) -> Result<Arc<Plan>, BootFault> {
        let projected = program.cpu_accesses(device).map_err(fault)?;
        let (key, lifetime) = program.source_lifetime_key();
        self.requests += 1;
        let revision = pools.descriptor_map_revision();
        if let Some(plan) = self.entries.get(&key)
            && let Some(changed) = plan.requalify(revision, images.install_epoch())
        {
            self.mapping_lends += u64::from(changed);
            self.lends += 1;
            let plan = plan.clone();
            self.report();
            return Ok(plan);
        }
        self.inserted = self.inserted.wrapping_add(1);
        let image_epoch = images.install_epoch();
        if self.inserted % 128 == 0 {
            self.entries.retain(|_, p| p.lifetime.strong_count() != 0);
        }
        let buffers = if let Some(previous) = self.entries.get(&key) {
            self.buffer_lends += 1;
            previous.buffers.clone()
        } else {
            self.projection_rows += projected.len() as u64;
            self.mapping_fragments += program.cpu_projection_fragments() as u64;
            Arc::new(buffers::Buffers::new(pools, program, projected, revision)?)
        };
        let plan = {
            let mut entries = images.entries()?;
            Plan::build(
                pools.geometry(),
                &mut entries,
                program,
                buffers,
                lifetime,
                image_epoch,
            )?
        };
        self.entries.insert(key, plan.clone());
        self.report();
        Ok(plan)
    }

    fn report(&self) {
        if self.requests.is_multiple_of(256) {
            platform::frame_trace::event(
                "nvn_input_plan",
                format_args!(
                    "requests={} lends={} builds={} projected_rows={} original_mapping_fragments={} retained_buffers={} unchanged_image_storage={}",
                    self.requests,
                    self.lends,
                    self.inserted,
                    self.projection_rows,
                    self.mapping_fragments,
                    self.buffer_lends,
                    self.mapping_lends,
                ),
            );
        }
    }
}

impl Plan {
    fn requalify(&self, revision: u64, image_epoch: u64) -> Option<bool> {
        let changed_map = self
            .map_revision
            .as_ref()
            .filter(|known| known.load(Ordering::Relaxed) != revision);
        let changed_images = self.image_epoch.load(Ordering::Relaxed) != image_epoch;
        let changed = changed_images || changed_map.is_some();
        if changed_images && self.missing_image || changed && !self.mapping.current() {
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

    fn build(
        pools: GeometryPools<'_>,
        images: &mut residency::Entries,
        program: &nvn::Program,
        buffers: Arc<buffers::Buffers>,
        lifetime: Weak<dyn Send + Sync>,
        image_epoch: u64,
    ) -> Result<Arc<Self>, BootFault> {
        let mut plan = Self {
            lifetime,
            buffers,
            writes: Arc::default(),
            images: BTreeMap::new(),
            aliases: Default::default(),
            map_revision: None,
            mapping: residency::MappingProof::default(),
            image_epoch: AtomicU64::new(image_epoch),
            missing_image: false,
            pools: Vec::new(),
        };
        let mut image_writes = Vec::new();
        let writes_mapping = images.append_writes(
            pools.index,
            program,
            &mut plan.images,
            &mut plan.pools,
            &mut image_writes,
        )?;
        let aliases = images.alias_points(pools, program)?;
        plan.aliases = aliases.points;
        plan.missing_image = aliases.missing;
        plan.mapping = residency::MappingProof::join([writes_mapping, aliases.mapping]);
        plan.map_revision = plan
            .mapping
            .has_dependencies()
            .then(|| AtomicU64::new(pools.revision));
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

fn coalesce_reads(ranges: &mut Reads) {
    ranges.sort_unstable_by_key(|(pool, range)| (pool.serial, range.start));
    let mut out = 0;
    for i in 0..ranges.len() {
        if out > 0
            && ranges[out - 1].0.serial == ranges[i].0.serial
            && ranges[out - 1].1.end >= ranges[i].1.start
        {
            ranges[out - 1].1.end = ranges[out - 1].1.end.max(ranges[i].1.end);
        } else {
            ranges.swap(out, i);
            out += 1;
        }
    }
    ranges.truncate(out);
}
