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
        let aliases =
            self.aliases
                .prepare(device, programs, plans.iter().map(|p| p.aliases.as_slice()))?;
        if plans
            .iter()
            .all(|p| p.reads.is_empty() && p.writes.is_empty() && p.images.is_empty())
        {
            let receipt = device.submit(&aliases.programs).map_err(fault)?;
            self.aliases.commit(aliases);
            return Ok(receipt);
        }
        let mut reads: Reads = Vec::new();
        let mut writes: Writes = BTreeMap::new();
        let mut images: ImageWrites = BTreeMap::new();
        for plan in plans {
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
            if let Some(seed) = Coherence::seed(device, staged)? {
                let mut batch = Vec::with_capacity(aliases.programs.len() + 1);
                batch.push(seed.work);
                batch.extend_from_slice(&aliases.programs);
                let receipt = device.submit(&batch).map_err(fault)?;
                self.coherence.commit_seed(seed.stamps);
                Ok(receipt)
            } else {
                device.submit(&aliases.programs).map_err(fault)
            }
        });
        let receipt = match submit {
            Ok(receipt) => receipt,
            Err(e) => {
                Coherence::release_unsubmitted(&*locked_space(space)?, &armed)?;
                return Err(e);
            }
        };
        self.aliases.commit(aliases);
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
        let incompatible = || {
            unsupported(
                "NVN physical storage alias",
                "simultaneous buffer/image authority without resident retile",
            )
        };
        let overlaps = |a: &Range<u64>, b: &Range<u64>| a.start < b.end && b.start < a.end;
        let overlaps_image = |range: &Range<u64>, images: &[ImagePage]| {
            images
                .iter()
                .any(|image| image.parts.iter().any(|p| overlaps(range, &p.cpu)))
        };
        for (_, range) in reads {
            let pages = (range.start & !(PAGE_SIZE - 1))..range.end;
            if self
                .pending
                .range(pages.clone())
                .any(|(_, row)| overlaps_image(range, &row.images))
                || images
                    .range(pages)
                    .any(|(_, active)| overlaps_image(range, active))
            {
                return Err(incompatible());
            }
        }
        for (&page, ranges) in writes {
            let prior = self
                .pending
                .get(&page)
                .map_or(&[][..], |row| row.images.as_slice());
            let planned = images
                .get(&page)
                .map_or(&[][..], |active| active.as_slice());
            if ranges
                .iter()
                .any(|r| overlaps_image(&r.range, prior) || overlaps_image(&r.range, planned))
            {
                return Err(incompatible());
            }
        }
        for (&page, planned) in images {
            let prior = self.pending.get(&page);
            if prior.is_some_and(|p| p.ranges.iter().any(|r| overlaps_image(&r.range, planned))) {
                return Err(incompatible());
            }
            for (i, a) in planned.iter().enumerate() {
                let earlier = planned[..i]
                    .iter()
                    .chain(prior.iter().flat_map(|p| p.images.iter()));
                for b in earlier {
                    if a.read.key.surface != b.read.key.surface && image_overlap(&a.parts, &b.parts)
                    {
                        return Err(incompatible());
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

fn image_overlap(a: &[residency::ImagePart], b: &[residency::ImagePart]) -> bool {
    let mut i = 0;
    let mut j = 0;
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        if x.cpu.end <= y.cpu.start {
            i += 1;
        } else if y.cpu.end <= x.cpu.start {
            j += 1;
        } else {
            return true;
        }
    }
    false
}
