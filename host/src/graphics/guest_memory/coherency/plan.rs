use super::super::pool::Pools;
use super::*;
use std::{collections::HashMap, sync::Weak};

type Reads = Vec<(Arc<Pool>, Range<u64>)>;
type Writes = BTreeMap<u64, Vec<CpuSpan>>;

struct Plan {
    lifetime: Weak<dyn Send + Sync>,
    reads: Reads,
    writes: Writes,
    pools: Vec<u64>,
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

    fn select(&mut self, pools: &Pools, program: &nvn::Program) -> Arc<Plan> {
        let (key, lifetime) = program.lifetime_key();
        if let Some(plan) = self.entries.get(&key) {
            return plan.clone();
        }
        self.inserted = self.inserted.wrapping_add(1);
        if self.inserted % 128 == 0 {
            self.entries.retain(|_, p| p.lifetime.strong_count() != 0);
        }
        let mut plan = Plan {
            lifetime,
            reads: Vec::new(),
            writes: BTreeMap::new(),
            pools: Vec::new(),
        };
        for access in program.buffer_accesses() {
            pools.cpu_spans(
                access.address,
                access.address + access.size,
                |pool, mut lo, hi| {
                    plan.pools.push(pool.serial);
                    if access.read {
                        plan.reads.push((pool.clone(), lo..hi));
                    }
                    if access.write {
                        while lo < hi {
                            let page = lo & !(PAGE_SIZE - 1);
                            let part_end = hi.min(page + PAGE_SIZE);
                            plan.writes.entry(page).or_default().push(CpuSpan {
                                pool: pool.clone(),
                                range: lo..part_end,
                            });
                            lo = part_end;
                        }
                    }
                },
            );
        }
        plan.pools.sort_unstable();
        plan.pools.dedup();
        let plan = Arc::new(plan);
        self.entries.insert(key, plan.clone());
        plan
    }
}

impl Resources {
    pub(in crate::graphics) fn submit(
        &mut self,
        device: &mut nvn::Device,
        programs: &[nvn::Program],
    ) -> Result<nvn::Submission, BootFault> {
        let plans: Vec<_> = programs
            .iter()
            .map(|p| self.coherence.plans.select(&self.pools, p))
            .collect();
        if plans
            .iter()
            .all(|p| p.reads.is_empty() && p.writes.is_empty())
        {
            return device.submit(programs).map_err(fault);
        }
        let space = shared_space();
        let mut reads: Reads = Vec::new();
        let mut writes: Writes = BTreeMap::new();
        for plan in plans {
            reads.extend_from_slice(&plan.reads);
            for (&page, at) in &plan.writes {
                writes.entry(page).or_default().extend_from_slice(at);
            }
        }
        let mut armed = BTreeMap::new();
        let mut staged = Staging::default();
        let prepare = (|| {
            let mut memory = locked_space(&space)?;
            for (&page, r) in &writes {
                if !self.coherence.pending.contains_key(&page) {
                    let generation = memory
                        .arm_gpu_write(GuestAddr::new(r[0].range.start), r[0].size())
                        .map_err(mem)?;
                    armed.insert(page, generation);
                }
            }
            reads.sort_unstable_by_key(|(_, r)| r.start);
            let mut united: Reads = Vec::new();
            for (pool, r) in reads {
                if let Some((prev_pool, prev)) = united.last_mut()
                    && prev_pool.serial == pool.serial
                    && prev.end >= r.start
                {
                    prev.end = prev.end.max(r.end);
                } else {
                    united.push((pool, r));
                }
            }
            let mut observation = memory.cpu_write_observation();
            for (pool, range) in united {
                self.coherence.capture(
                    &mut memory,
                    &pool,
                    range,
                    false,
                    &mut observation,
                    &mut staged,
                )?;
            }
            Ok(())
        })();
        let submit = prepare.and_then(|()| {
            if let Some(seed) = Coherence::seed(device, staged)? {
                let mut batch = Vec::with_capacity(programs.len() + 1);
                batch.push(seed.work);
                batch.extend_from_slice(programs);
                let receipt = device.submit(&batch).map_err(fault)?;
                self.coherence.commit_seed(seed.stamps);
                Ok(receipt)
            } else {
                device.submit(programs).map_err(fault)
            }
        });
        let receipt = match submit {
            Ok(receipt) => receipt,
            Err(e) => {
                Coherence::release_unsubmitted(&*locked_space(&space)?, &armed)?;
                return Err(e);
            }
        };
        for (page, mut ranges) in writes {
            let row = self
                .coherence
                .pending
                .entry(page)
                .or_insert_with(|| Writer {
                    generation: armed[&page],
                    submission: receipt.value(),
                    ranges: Vec::new(),
                });
            row.submission = receipt.value();
            row.ranges.append(&mut ranges);
            coalesce(&mut row.ranges);
        }
        Ok(receipt)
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
