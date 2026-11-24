//! Give an optional raw writer a real old-byte source before it can publish
//! authority. These guards belong to the original Ready interval, not to
//! an issued writer until its exact physical sequence has been accepted.
use super::{inputs::IssueInputs, *};
use residency::AliasPrefix;

const MAX_HOLES: usize = 4;
const MAX_READY_RESERVATIONS: usize = 64;

pub(super) struct Wanted {
    holes: Vec<CpuSpan>,
    predecessors: usize,
}

impl Wanted {
    pub(super) fn select(
        resources: &Resources,
        plan: &Plan,
        pending: &IssueInputs,
        aliases: Option<&AliasPrefix>,
    ) -> Result<Self, &'static str> {
        let mut wanted = Self {
            holes: Vec::new(),
            predecessors: 0,
        };
        if plan.writes.is_empty() {
            return Ok(wanted);
        }
        let state = resources
            .coherence
            .authority
            .lock()
            .map_err(|_| "authority-lock")?;
        for write in plan.writes.iter() {
            let owner = Backing(write.pool.clone());
            // Live CPU pool imports cannot overlap. A different backing at
            // this address is stale evidence, never an old-byte source.
            if state.raw.covers(&write.range, &owner) {
                continue;
            }
            if state
                .raw
                .overlaps(write.range.clone())
                .any(|(_, old)| old != &owner)
            {
                return Err("preservation-foreign-raw");
            }
            for missing in state.raw.gaps(write.range.clone()) {
                let pool = &write.pool;
                if !pool.is_live() || pool.cpu() != Some(pool.address) {
                    return Err("preservation-pool");
                }
                let raw = pool
                    .cpu_slice(missing.start, missing.end - missing.start)
                    .map_err(|_| "preservation-pool")?;
                if resources.aliases.gated_preservation_has_image(
                    aliases,
                    raw.address()..raw.address() + raw.size(),
                ) {
                    return Err("preservation-image-source");
                }
                let holes = pending.raw_holes(missing.clone(), &owner)?;
                if holes.as_slice() != [missing] {
                    wanted.predecessors += 1;
                }
                for range in holes {
                    let page = range.start & !(PAGE_SIZE - 1);
                    if wanted.holes.len() == MAX_HOLES
                        || range.end - page > PAGE_SIZE
                        || range.start % 4 != 0
                        || range.end % 4 != 0
                    {
                        return Err("preservation-footprint");
                    }
                    wanted.holes.push(CpuSpan {
                        pool: pool.clone(),
                        range,
                    });
                }
            }
        }
        Ok(wanted)
    }

    pub(super) fn needs_cpu(&self) -> bool {
        !self.holes.is_empty()
    }

    pub(super) fn predecessors(&self) -> usize {
        self.predecessors
    }

    pub(super) fn reserve(
        &self,
        authority: &Authority,
        memory: &mut memory::AddressSpace,
        pending: &IssueInputs,
    ) -> Result<Protection, &'static str> {
        if pending.protection_count() == MAX_READY_RESERVATIONS {
            return Err("preservation-ready-limit");
        }
        let guard = memory.cpu_guard().ok_or("preservation-native-guard")?;
        if !guard.is_active() {
            return Err("preservation-native-guard");
        }
        let mut keep = Protection {
            authority: authority.clone(),
            guard,
            ranges: Vec::with_capacity(self.holes.len()),
            pages: Vec::new(),
            armed: Vec::new(),
        };
        {
            let mut state = authority.lock().map_err(|_| "authority-lock")?;
            for hole in &self.holes {
                let at = GuestAddr::new(hole.range.start);
                if !memory.readable(at, hole.size()) || !memory.writable(at, hole.size()) {
                    return Err("preservation-permission");
                }
                if state
                    .preserving
                    .overlaps(hole.range.clone())
                    .next()
                    .is_some()
                {
                    return Err("preservation-reserved");
                }
                state.preserving.set(hole.range.clone(), ());
                keep.ranges.push(hole.range.clone());
            }
        }
        for hole in &self.holes {
            let page = hole.range.start & !(PAGE_SIZE - 1);
            let committed = authority
                .lock()
                .map_err(|_| "authority-lock")?
                .guards
                .at(page)
                .copied();
            let known = committed
                .or_else(|| keep.generation(page))
                .or_else(|| pending.protection_generation(page));
            if keep.guard.generation(page) != known {
                return Err("preservation-guard-owner");
            }
            let generation = if let Some(generation) = known {
                generation
            } else {
                let result = memory.arm_gpu_write(GuestAddr::new(page), PAGE_SIZE);
                // An error after PTE revocation still leaves a generation
                // to roll back. Do not manufacture authority from that arm.
                if let Some(generation) = keep.guard.generation(page) {
                    keep.armed.push((page..page + PAGE_SIZE, generation));
                }
                let generation = result.map_err(|_| "preservation-arm")?;
                if keep.generation(page) != Some(generation) {
                    return Err("preservation-guard-generation");
                }
                generation
            };
            keep.pages.push((page, generation));
        }
        Ok(keep)
    }

    /// The original input capture runs under these same guards. Do not
    /// duplicate its exact read copies or renew their source proofs.
    pub(super) fn capture_unread(
        &self,
        coherence: &mut Coherence,
        device: &nvn::Device,
        space: &SharedSpace,
        memory: &mut memory::AddressSpace,
        plan: &Plan,
    ) -> Result<Option<(seed::Seed, nvn::Program)>, BootFault> {
        let mut staged = Staging::new(device);
        let mut observation = memory.cpu_write_observation();
        for hole in &self.holes {
            for range in unread(hole, &plan.buffers.reads) {
                coherence.capture(
                    memory,
                    &hole.pool,
                    range,
                    true,
                    &mut observation,
                    &mut staged,
                )?;
            }
        }
        coherence
            .seed(device, space, staged)?
            .map(|seed| {
                let program = seed.record(device)?;
                Ok((seed, program))
            })
            .transpose()
    }
}

pub(super) struct Protection {
    authority: Authority,
    guard: memory::CpuGuard,
    ranges: Vec<Range<u64>>,
    pages: Vec<(u64, u64)>,
    armed: Vec<(Range<u64>, u64)>,
}

impl Protection {
    pub(super) fn armed(&self) -> &[(Range<u64>, u64)] {
        &self.armed
    }

    pub(super) fn generation(&self, page: u64) -> Option<u64> {
        self.armed
            .iter()
            .find(|(range, _)| range.contains(&page))
            .map(|(_, generation)| *generation)
    }

    pub(super) fn bytes(&self) -> u64 {
        self.ranges.iter().map(|r| r.end - r.start).sum()
    }

    pub(super) fn validate(&self) -> Result<(), BootFault> {
        for &(page, generation) in &self.pages {
            if self.guard.generation(page) != Some(generation) {
                return Err(fault((
                    "conditional preservation lost guard before issue",
                    page,
                )));
            }
        }
        Ok(())
    }

    pub(super) fn accept(mut self, armed: &mut Vec<(Range<u64>, u64)>) {
        armed.append(&mut self.armed);
        // The submission owner clears exact reservation ranges atomically
        // with real raw/receipt publication, not in the rollback path.
        self.ranges.clear();
    }
}

impl Drop for Protection {
    fn drop(&mut self) {
        if self.ranges.is_empty() {
            return;
        }
        let rollback = (|| -> Result<(), BootFault> {
            for (range, generation) in &self.armed {
                if !self
                    .guard
                    .release(range.start, range.end - range.start, *generation)
                    .map_err(fault)?
                {
                    return Err(fault((
                        "preservation guard changed before rollback",
                        range.start,
                    )));
                }
            }
            let mut state = self.authority.lock()?;
            for range in self.ranges.drain(..) {
                state.preserving.remove(range);
            }
            Ok(())
        })();
        if let Err(error) = rollback {
            // Continuing could strand a guest fault on an unpublished guard.
            eprintln!("nvn: conditional preservation rollback failed: {error:?}");
            std::process::abort();
        }
    }
}

fn unread(hole: &CpuSpan, reads: &Reads) -> Vec<Range<u64>> {
    let mut at = hole.range.start;
    let mut result = Vec::new();
    for (pool, read) in reads {
        if pool.serial != hole.pool.serial || read.end <= at || hole.range.end <= read.start {
            continue;
        }
        if at < read.start {
            result.push(at..read.start);
        }
        at = read.end.min(hole.range.end);
    }
    if at < hole.range.end {
        result.push(at..hole.range.end);
    }
    result
}
