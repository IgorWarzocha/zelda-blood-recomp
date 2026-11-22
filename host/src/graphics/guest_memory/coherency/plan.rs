use super::super::pool::Pools;
use super::*;
use std::{
    collections::{HashMap, HashSet},
    sync::Weak,
};

mod gate;
pub(in crate::graphics) use gate::PredicateInputs;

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
        };
        for access in program.buffer_accesses() {
            pools.cpu_spans(
                access.address,
                access.address + access.size,
                |pool, lo, hi| {
                    plan.pools.push(pool.serial);
                    if access.read {
                        plan.reads.push((pool.clone(), lo..hi));
                    }
                    if access.write {
                        plan.writes.push(CpuSpan {
                            pool: pool.clone(),
                            range: lo..hi,
                        });
                    }
                },
            );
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
        coalesce(&mut plan.writes);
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
        self.submit_prepared_on(device, space, programs, Vec::new())
    }

    pub(in crate::graphics) fn submit_prepared_on(
        &mut self,
        device: &mut nvn::Device,
        space: &SharedSpace,
        programs: &[nvn::Program],
        inputs: Vec<(usize, PredicateInputs)>,
    ) -> Result<nvn::Submission, BootFault> {
        if inputs.windows(2).any(|pair| pair[0].0 >= pair[1].0)
            || inputs.iter().any(|(at, captured)| {
                programs.get(*at).is_none_or(|program| {
                    program.lifetime_key().0 != captured.original.lifetime_key().0
                })
            })
        {
            return Err(fault("predicate input source changed before issue"));
        }
        let _issue = platform::frame_trace::Span::begin(
            "nvn_issue",
            format_args!("programs={}", programs.len()),
        );
        self.import_guarded_images(
            device,
            programs
                .iter()
                .flat_map(nvn::Program::texture_import_candidates),
        )?;
        let select = platform::frame_trace::Span::begin(
            "nvn_issue_plans",
            format_args!("programs={}", programs.len()),
        );
        let mut captured = inputs.iter().peekable();
        let plans: Vec<_> = programs
            .iter()
            .enumerate()
            .map(|(at, program)| {
                if let Some((_, input)) = captured.next_if(|(index, _)| *index == at) {
                    Ok(input.plan.clone())
                } else {
                    self.coherence
                        .plans
                        .select(&self.pools, &self.images, program)
                }
            })
            .collect::<Result<_, BootFault>>()?;
        drop(select);
        if plans
            .iter()
            .all(|p| p.reads.is_empty() && p.writes.is_empty() && p.images.is_empty())
        {
            let aliases = self.aliases.prepare(
                device,
                programs,
                plans.iter().map(|p| p.aliases.as_slice()),
                residency::LinkImages::new(&self.images, &self.pools),
                &[],
                WordLoan::new(Some(space), None),
            )?;
            let receipt = aliases.submit(device)?;
            self.aliases.commit(aliases, &receipt);
            return Ok(receipt);
        }
        let capture = platform::frame_trace::Span::begin(
            "nvn_issue_inputs",
            format_args!("programs={}", programs.len()),
        );
        let mut reads: Reads = Vec::new();
        let mut writes: Writes = Vec::new();
        let mut images: ImageWrites = BTreeMap::new();
        let mut staged = Staging::new(device);
        let mut inputs = inputs.into_iter().peekable();
        for (at, plan) in plans.iter().enumerate() {
            if inputs.peek().is_some_and(|(index, _)| *index == at) {
                let (_, captured) = inputs.next().unwrap();
                staged.absorb(captured.staged);
            } else {
                reads.extend_from_slice(&plan.reads);
            }
            writes.extend_from_slice(&plan.writes);
            for (&page, at) in &plan.images {
                images.entry(page).or_default().extend_from_slice(at);
            }
        }
        coalesce(&mut writes);
        // Captured inputs already own their CPU byte cut and admitted planes.
        // Only uncaptured inputs read canonical RAM below. Their immutable seeds
        // precede the entire prefix, so later ordered GPU producers still win.
        self.coherence.authority.lock()?.check_planes(
            reads.iter().map(|(p, r)| (p, r)),
            &writes,
            &images,
        )?;
        let guards = publication::scopes(
            writes
                .iter()
                .map(|r| (r.range.start, r.size()))
                .chain(images.keys().map(|p| (*p, PAGE_SIZE))),
        )?;
        let mut armed = Vec::new();
        let mut authority_pending = false;
        let prepare = (|| {
            let mut memory = locked_space(space)?;
            self.coherence.authority.begin(&memory, &writes, &images)?;
            authority_pending = true;
            let arming = platform::frame_trace::Span::begin(
                "nvn_input_guards",
                format_args!("spans={}", guards.len()),
            );
            for span in &guards {
                let gaps: Vec<_> = self.coherence.authority.lock()?.guards.gaps(span.clone());
                for gap in gaps {
                    let mut lo = gap.start;
                    while lo < gap.end {
                        let map = memory.query(GuestAddr::new(lo)).map_err(mem)?;
                        let end = gap.end.min(add(map.base.get(), map.size)?);
                        if end <= lo {
                            return Err(fault("empty CPU guard mapping"));
                        }
                        let generation = memory
                            .arm_gpu_write(GuestAddr::new(lo), end - lo)
                            .map_err(mem)?;
                        armed.push((lo..end, generation));
                        lo = end;
                    }
                }
            }
            drop(arming);
            let _reads = platform::frame_trace::Span::begin(
                "nvn_input_capture",
                format_args!("reads={}", reads.len()),
            );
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
            Ok(memory)
        })();
        if platform::frame_trace::event_enabled("nvn_input_bytes") {
            platform::frame_trace::event(
                "nvn_input_bytes",
                format_args!(
                    "programs={} copied={} unchanged={} copies={}",
                    programs.len(),
                    staged.copied(),
                    staged.reused_bytes,
                    staged.runs.len()
                ),
            );
        }
        let prepared = prepare.and_then(|memory| {
            self.coherence
                .seed(device, space, staged)
                .map(|seed| (memory, seed))
        });
        drop(capture);
        let submit = prepared.and_then(|(memory, seed)| {
            let aliases = self.aliases.prepare(
                device,
                programs,
                plans.iter().map(|p| p.aliases.as_slice()),
                residency::LinkImages::new(&self.images, &self.pools),
                seed.as_ref().map_or(&[][..], |s| s.physical.as_slice()),
                WordLoan::new(Some(space), Some(memory)),
            )?;
            let issue = platform::frame_trace::Span::begin(
                "nvn_issue_driver",
                format_args!("programs={}", programs.len()),
            );
            let work = seed.as_ref().map(|s| s.record(device)).transpose()?;
            let receipt = aliases.submit_seeded(device, work)?;
            self.aliases.commit(aliases, &receipt);
            if let Some(seed) = seed {
                seed.trace_video(&receipt);
                self.coherence.commit_seed(seed.stamps);
            }
            drop(issue);
            Ok(receipt)
        });
        let receipt = match submit {
            Ok(receipt) => receipt,
            Err(e) => {
                if authority_pending {
                    self.coherence
                        .authority
                        .rollback(&*locked_space(space)?, &armed)?;
                }
                return Err(e);
            }
        };
        self.coherence
            .authority
            .commit(armed, guards, &receipt, writes, images)?;
        Ok(receipt)
    }
}

impl State {
    fn check_planes<'a>(
        &self,
        reads: impl Iterator<Item = (&'a Arc<Pool>, &'a Range<u64>)>,
        writes: &'a [CpuSpan],
        images: &ImageWrites,
    ) -> Result<(), BootFault> {
        if self.images.is_empty() && images.is_empty() {
            return Ok(());
        }
        for (pool, range) in reads.chain(writes.iter().map(|r| (&r.pool, &r.range))) {
            let pages = (range.start & !(PAGE_SIZE - 1))..range.end;
            for (page, prior) in self.images.range(pages.clone()) {
                reject_overlap(
                    "raw/prior-converted-image",
                    pool,
                    range,
                    prior,
                    self.versions.at(*page).map(|r| r.0.value()),
                )?;
            }
            for (_, active) in images.range(pages) {
                reject_overlap("raw/batch-converted-image", pool, range, active, None)?;
            }
        }
        for (&page, planned) in images {
            let receipt = self.versions.at(page).map(|r| r.0.value());
            for (span, pool) in self.raw.overlaps(page..page + PAGE_SIZE) {
                reject_overlap(
                    "converted-image/prior-raw",
                    &pool.0,
                    &span,
                    planned,
                    receipt,
                )?;
            }
            for (i, a) in planned.iter().enumerate() {
                for b in planned[..i]
                    .iter()
                    .chain(self.images.get(&page).into_iter().flatten())
                {
                    if a.read.key.surface != b.read.key.surface
                        && let Some(overlap) = image_overlap(&a.parts, &b.parts)
                    {
                        return Err(unsupported(
                            "NVN converted texture alias",
                            format!(
                                "exact={overlap:#x?} first={:?} second={:?} prior_receipt={receipt:?}",
                                a.read.key, b.read.key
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
