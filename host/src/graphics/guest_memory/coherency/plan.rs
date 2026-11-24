use super::super::pool::Pools;
use super::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Weak,
};

mod gate;
mod inputs;
mod issue;
mod planes;
mod preservation;
pub(in crate::graphics) use gate::{GateInputs, IssuePreparation};
pub(in crate::graphics) use inputs::{IssueInputs, OperationInput};

type Reads = Vec<(Arc<Pool>, Range<u64>)>;
type Writes = Vec<CpuSpan>;
type ImageWrites = BTreeMap<u64, Vec<ImagePage>>;

struct Plan {
    lifetime: Weak<dyn Send + Sync>,
    reads: Reads,
    writes: Writes,
    images: ImageWrites,
    aliases: Vec<residency::AliasPoint>,
    map_revision: Option<u64>,
    image_epoch: Option<u64>,
    pools: Vec<u64>,
    trace: input_trace::Plan,
}

#[derive(Default)]
pub(super) struct Plans {
    entries: HashMap<u64, Arc<Plan>>,
    inserted: u64,
}

impl Plans {
    pub(super) fn retire(&mut self, serial: u64) {
        self.entries.retain(|_, p| !p.pools.contains(&serial));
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
    ) -> Result<Arc<Plan>, BootFault> {
        let (key, lifetime) = program.lifetime_key();
        let revision = pools.descriptor_map_revision();
        if let Some(plan) = self.entries.get(&key)
            && plan.map_revision.is_none_or(|r| r == revision)
            && plan
                .image_epoch
                .is_none_or(|epoch| epoch == images.install_epoch())
        {
            return Ok(plan.clone());
        }
        self.inserted = self.inserted.wrapping_add(1);
        let image_epoch = images.install_epoch();
        if self.inserted % 128 == 0 {
            self.entries.retain(|_, p| p.lifetime.strong_count() != 0);
        }
        let mut plan = Plan {
            lifetime,
            reads: Vec::new(),
            writes: Vec::new(),
            images: BTreeMap::new(),
            aliases: Vec::new(),
            map_revision: None,
            image_epoch: None,
            pools: Vec::new(),
            trace: input_trace::Plan::default(),
        };
        let provenance = input_trace::Provenance::new(program);
        for access in program.buffer_accesses() {
            pools.cpu_aliases(
                access.address,
                access.address + access.size,
                |pool, caller, end, lo| {
                    let hi = lo + (end - caller);
                    plan.pools.push(pool.serial);
                    plan.trace
                        .lineage
                        .map(pool.serial, caller..end, lo, access.read, access.write);
                    if access.read {
                        plan.reads.push((pool.clone(), lo..hi));
                        if let Some(provenance) = &provenance {
                            plan.trace.project(provenance, pool.serial, caller..end, lo);
                        }
                    }
                    if access.write {
                        if provenance.is_some() {
                            plan.trace.write(pool.serial, lo..hi);
                        }
                        plan.writes.push(CpuSpan {
                            pool: pool.clone(),
                            range: lo..hi,
                        });
                    }
                },
            );
        }
        if let Some(provenance) = provenance {
            plan.trace.finish(provenance, revision);
        }
        if images.append_writes(
            pools,
            program,
            &mut plan.images,
            &mut plan.pools,
            &mut plan.writes,
        )? {
            plan.map_revision = Some(revision);
        }
        let aliases = images.alias_points(pools, program)?;
        plan.aliases = aliases.points;
        plan.image_epoch = aliases.missing.then_some(image_epoch);
        if aliases.mapped {
            plan.map_revision = Some(revision);
        }
        coalesce_reads(&mut plan.reads);
        coalesce(&mut plan.writes);
        plan.pools.sort_unstable();
        plan.pools.dedup();
        let plan = Arc::new(plan);
        self.entries.insert(key, plan.clone());
        Ok(plan)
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
