use super::super::pool::Pools;
use super::*;
use std::{collections::HashMap, sync::Weak};

type Reads = Vec<(Arc<Pool>, Range<u64>)>;
type Writes = BTreeMap<u64, Vec<CpuSpan>>;
type ImageWrites = BTreeMap<u64, Vec<ImagePage>>;

struct Plan {
    lifetime: Weak<dyn Send + Sync>,
    reads: Reads,
    writes: Writes,
    images: ImageWrites,
    aliases: Vec<residency::AliasPoint>,
    map_revision: Option<u64>,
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
        {
            return Ok(plan.clone());
        }
        self.inserted = self.inserted.wrapping_add(1);
        if self.inserted % 128 == 0 {
            self.entries.retain(|_, p| p.lifetime.strong_count() != 0);
        }
        let mut plan = Plan {
            lifetime,
            reads: Vec::new(),
            writes: BTreeMap::new(),
            images: BTreeMap::new(),
            aliases: Vec::new(),
            map_revision: None,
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
        if images.append_writes(
            pools,
            program.texture_accesses(),
            &mut plan.images,
            &mut plan.pools,
            &mut plan.writes,
        )? {
            plan.map_revision = Some(revision);
        }
        let (aliases, virtual_alias) = images.alias_points(pools, program)?;
        plan.aliases = aliases;
        if virtual_alias {
            plan.map_revision = Some(revision);
        }
        plan.pools.sort_unstable();
        plan.pools.dedup();
        let plan = Arc::new(plan);
        self.entries.insert(key, plan.clone());
        Ok(plan)
    }
}

impl Resources {
    pub(in crate::graphics) fn submit_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        programs: &[nvn::Program],
    ) -> Result<nvn::Submission, BootFault> {
        let plans: Vec<_> = programs
            .iter()
            .map(|p| self.coherence.plans.select(&self.pools, &self.images, p))
            .collect::<Result<_, _>>()?;
        if plans
            .iter()
            .all(|p| p.reads.is_empty() && p.writes.is_empty() && p.images.is_empty())
        {
            let aliases = self.aliases.prepare(
                device,
                programs,
                plans.iter().map(|p| p.aliases.as_slice()),
                &[],
            )?;
            let receipt = device.submit(&aliases.programs).map_err(fault)?;
            self.aliases.commit(aliases);
            return Ok(receipt);
        }
        let mut reads: Reads = Vec::new();
        let mut writes: Writes = BTreeMap::new();
        let mut images: ImageWrites = BTreeMap::new();
        for plan in &plans {
            reads.extend_from_slice(&plan.reads);
            for (&page, at) in &plan.writes {
                writes.entry(page).or_default().extend_from_slice(at);
            }
            for (&page, at) in &plan.images {
                images.entry(page).or_default().extend_from_slice(at);
            }
        }
        self.coherence.check_planes(&reads, &writes, &images)?;
        let mut armed = BTreeMap::new();
        let mut staged = Staging::default();
        let prepare = (|| {
            let mut memory = locked_space(space)?;
            let sources = writes
                .iter()
                .map(|(&page, r)| (page, &r[0].range))
                .chain(images.iter().map(|(&page, r)| (page, &r[0].parts[0].cpu)));
            for (page, r) in sources {
                if !self.coherence.pending.contains_key(&page) {
                    if let std::collections::btree_map::Entry::Vacant(owner) = armed.entry(page) {
                        let generation = memory
                            .arm_gpu_write(GuestAddr::new(r.start), r.end - r.start)
                            .map_err(mem)?;
                        owner.insert(generation);
                    }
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
            let seed = Coherence::seed(device, staged)?;
            let aliases = self.aliases.prepare(
                device,
                programs,
                plans.iter().map(|p| p.aliases.as_slice()),
                seed.as_ref().map_or(&[][..], |s| s.physical.as_slice()),
            )?;
            let receipt = if let Some(seed) = seed {
                let mut batch = Vec::with_capacity(aliases.programs.len() + 1);
                batch.push(seed.work);
                batch.extend_from_slice(&aliases.programs);
                let receipt = device.submit(&batch).map_err(fault)?;
                self.coherence.commit_seed(seed.stamps);
                receipt
            } else {
                device.submit(&aliases.programs).map_err(fault)?
            };
            self.aliases.commit(aliases);
            Ok(receipt)
        });
        let receipt = match submit {
            Ok(receipt) => receipt,
            Err(e) => {
                Coherence::release_unsubmitted(&*locked_space(space)?, &armed)?;
                return Err(e);
            }
        };
        for (page, mut ranges) in writes {
            let row = self.coherence.writer(page, &armed, &receipt);
            row.ranges.append(&mut ranges);
            coalesce(&mut row.ranges);
        }
        for (page, recorded) in images {
            let row = self.coherence.writer(page, &armed, &receipt);
            for image in recorded {
                if !row
                    .images
                    .iter()
                    .any(|previous| previous.read.key == image.read.key)
                {
                    row.images.push(image);
                }
            }
        }
        Ok(receipt)
    }
}

impl Coherence {
    fn writer(
        &mut self,
        page: u64,
        armed: &BTreeMap<u64, u64>,
        receipt: &nvn::Submission,
    ) -> &mut Writer {
        let row = self.pending.entry(page).or_insert_with(|| Writer {
            generation: armed[&page],
            submission: receipt.value(),
            ranges: Vec::new(),
            images: Vec::new(),
        });
        row.submission = receipt.value();
        row
    }

    fn check_planes(
        &self,
        reads: &Reads,
        writes: &Writes,
        images: &ImageWrites,
    ) -> Result<(), BootFault> {
        for (pool, range) in reads {
            let pages = (range.start & !(PAGE_SIZE - 1))..range.end;
            for (_, row) in self.pending.range(pages.clone()) {
                reject_overlap(
                    "raw-read/prior-image-write",
                    pool,
                    range,
                    &row.images,
                    Some(row.submission),
                )?;
            }
            for (_, active) in images.range(pages) {
                reject_overlap("raw-read/batch-image-write", pool, range, active, None)?;
            }
        }
        for (&page, ranges) in writes {
            let prior = self.pending.get(&page);
            let planned = images
                .get(&page)
                .map_or(&[][..], |active| active.as_slice());
            for r in ranges {
                if let Some(row) = prior {
                    reject_overlap(
                        "raw-write/prior-image-write",
                        &r.pool,
                        &r.range,
                        &row.images,
                        Some(row.submission),
                    )?;
                }
                reject_overlap(
                    "raw-write/batch-image-write",
                    &r.pool,
                    &r.range,
                    planned,
                    None,
                )?;
            }
        }
        for (&page, planned) in images {
            let prior = self.pending.get(&page);
            if let Some(row) = prior {
                for r in &row.ranges {
                    reject_overlap(
                        "image-write/prior-raw-write",
                        &r.pool,
                        &r.range,
                        planned,
                        Some(row.submission),
                    )?;
                }
            }
            for (i, a) in planned.iter().enumerate() {
                let earlier = planned[..i]
                    .iter()
                    .chain(prior.iter().flat_map(|p| p.images.iter()));
                for b in earlier {
                    if a.read.key.surface != b.read.key.surface
                        && let Some(overlap) = image_overlap(&a.parts, &b.parts)
                    {
                        return Err(unsupported(
                            "NVN physical storage alias",
                            format!(
                                "CPU-mapped image-write/image-write exact={overlap:#x?} first={:?} second={:?} prior_receipt={:?}",
                                a.read.key,
                                b.read.key,
                                prior.map(|p| p.submission),
                            ),
                        ));
                    }
                }
            }
        }
        Ok(())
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

fn reject_overlap(
    relation: &str,
    pool: &Pool,
    raw: &Range<u64>,
    images: &[ImagePage],
    receipt: Option<u64>,
) -> Result<(), BootFault> {
    for image in images {
        if let Some(part) = image
            .parts
            .iter()
            .find(|p| p.cpu.start < raw.end && raw.start < p.cpu.end)
        {
            let overlap = raw.start.max(part.cpu.start)..raw.end.min(part.cpu.end);
            return Err(unsupported(
                "NVN physical storage alias",
                format!(
                    "CPU-mapped {relation} exact={overlap:#x?} raw={raw:#x?} pool={} pool_base={:#x} flags={:#x} image={:?} prior_receipt={receipt:?}",
                    pool.serial, pool.address, pool.flags, image.read.key,
                ),
            ));
        }
    }
    Ok(())
}

fn image_overlap(a: &[residency::ImagePart], b: &[residency::ImagePart]) -> Option<Range<u64>> {
    let mut i = 0;
    let mut j = 0;
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        if x.cpu.end <= y.cpu.start {
            i += 1;
        } else if y.cpu.end <= x.cpu.start {
            j += 1;
        } else {
            return Some(x.cpu.start.max(y.cpu.start)..x.cpu.end.min(y.cpu.end));
        }
    }
    None
}
