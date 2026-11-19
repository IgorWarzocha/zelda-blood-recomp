//! Guest RAM remains canonical for CPU writes. Submitted GPU writes keep
//! ownership of exact buffer bytes, protecting their enclosing native pages.
mod plan;
mod publication;
use super::super::native_backend::{SharedDevice, lock_device};
use super::{pool::Pool, residency::ImagePage, *};
use crate::{active, map::SharedSpace};
use memory::{CpuSourceStamp, CpuWriteObservation, GuestAddr, PAGE_SIZE};
use publication::{PagePublication, ReadyPage};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct Coherence {
    stamps: BTreeMap<(u64, u64, u64), CpuSourceStamp>,
    pending: BTreeMap<u64, Writer>,
    plans: plan::Plans,
}

struct Writer {
    generation: u64,
    submission: u64,
    ranges: Vec<CpuSpan>,
    images: Vec<ImagePage>,
}

#[derive(Clone)]
pub(super) struct CpuSpan {
    pub(super) pool: Arc<Pool>,
    pub(super) range: Range<u64>,
}

impl CpuSpan {
    fn size(&self) -> u64 {
        self.range.end - self.range.start
    }
}

fn shared_space() -> SharedSpace {
    active::with_rest(|rest| rest.space.clone())
}

fn locked_space(
    space: &SharedSpace,
) -> Result<std::sync::MutexGuard<'_, memory::AddressSpace>, BootFault> {
    space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })
}

fn mem(detail: memory::Error) -> BootFault {
    BootFault::Memory { detail }
}

impl Coherence {
    pub fn retire(&mut self, serial: u64) {
        self.stamps.retain(|(owner, _, _), _| *owner != serial);
        self.plans.retire(serial);
    }

    fn gaps(&self, start: u64, end: u64) -> Vec<Range<u64>> {
        let mut out = Vec::new();
        let mut cursor = start;
        for (_, pending) in self.pending.range((start & !(PAGE_SIZE - 1))..end) {
            for writer in &pending.ranges {
                let r = &writer.range;
                if cursor >= end || r.end <= cursor {
                    continue;
                }
                if r.start > cursor {
                    out.push(cursor..r.start.min(end));
                }
                cursor = r.end.min(end);
            }
        }
        if cursor < end {
            out.push(cursor..end);
        }
        out
    }

    fn capture(
        &self,
        space: &mut memory::AddressSpace,
        pool: &Arc<Pool>,
        range: Range<u64>,
        force: bool,
        observation: &mut CpuWriteObservation,
        staging: &mut Staging,
    ) -> Result<(), BootFault> {
        let Some(base) = pool.source else {
            return Ok(());
        };
        debug_assert_eq!(base, pool.address);
        for gap in self.gaps(range.start, range.end) {
            let mut start = gap.start;
            while start < gap.end {
                let end = gap.end.min((start & !(PAGE_SIZE - 1)) + PAGE_SIZE);
                let size = end - start;
                let key = (pool.serial, start, size);
                let guest = GuestAddr::new(start);
                start = end;
                if !force
                    && let Some(stamp) = self.stamps.get(&key)
                    && space
                        .cpu_source_unchanged_observed(stamp, observation)
                        .map_err(mem)?
                {
                    continue;
                }
                let stamp = space
                    .cpu_source_stamp_observed(guest, size, observation)
                    .map_err(mem)?;
                let run = staging.append(pool, key.1);
                space
                    .canonical_read_append(guest, length(size)?, run)
                    .map_err(mem)?;
                staging.stamps.push((key, stamp));
            }
        }
        Ok(())
    }

    fn seed(device: &nvn::Device, staged: Staging) -> Result<Option<Seed>, BootFault> {
        if staged.runs.is_empty() {
            return Ok(None);
        }
        let runs = staged
            .runs
            .into_iter()
            .map(|(pool, start, bytes)| {
                let dst = pool.cpu_slice(start, bytes.len() as u64)?;
                Ok((dst, bytes))
            })
            .collect::<Result<Vec<_>, BootFault>>()?;
        let work = device
            .compile(|r| {
                for (destination, bytes) in &runs {
                    r.upload_physical(destination, bytes)?;
                }
                Ok(())
            })
            .map_err(fault)?;
        Ok(Some(Seed {
            physical: runs
                .iter()
                .map(|(s, _)| s.address()..s.address() + s.size())
                .collect(),
            work,
            stamps: staged.stamps,
        }))
    }

    fn commit_seed(&mut self, stamps: Vec<(SourceRange, Option<CpuSourceStamp>)>) {
        for (key, stamp) in stamps {
            if let Some(stamp) = stamp {
                self.stamps.insert(key, stamp);
            } else {
                self.stamps.remove(&key);
            }
        }
    }

    fn release_unsubmitted(
        space: &memory::AddressSpace,
        new: &BTreeMap<u64, u64>,
    ) -> Result<(), BootFault> {
        if new.is_empty() {
            return Ok(());
        }
        let guard = space
            .cpu_guard()
            .ok_or_else(|| fault("missing NVN CPU guard"))?;
        for (&page, &generation) in new {
            if !guard.release(page, PAGE_SIZE, generation).map_err(fault)? {
                return Err(fault(("NVN guard changed before rollback", page)));
            }
        }
        Ok(())
    }

    pub fn upload(
        &mut self,
        aliases: &mut residency::Aliases,
        device: &mut nvn::Device,
        pool: &Arc<Pool>,
        start: u64,
        size: u64,
    ) -> Result<(), BootFault> {
        let space = shared_space();
        let mut staged = Staging::default();
        self.capture(
            &mut *locked_space(&space)?,
            pool,
            start..add(start, size)?,
            true,
            &mut CpuWriteObservation::default(),
            &mut staged,
        )?;
        if let Some(seed) = Self::seed(device, staged)? {
            device.submit(&[seed.work]).map_err(fault)?;
            for span in seed.physical {
                aliases.raw_write(span);
            }
            self.commit_seed(seed.stamps);
        }
        Ok(())
    }
}

type SourceRange = (u64, u64, u64);

struct Seed {
    physical: Vec<Range<u64>>,
    work: nvn::Program,
    stamps: Vec<(SourceRange, Option<CpuSourceStamp>)>,
}

#[derive(Default)]
struct Staging {
    runs: Vec<(Arc<Pool>, u64, Vec<u8>)>,
    stamps: Vec<(SourceRange, Option<CpuSourceStamp>)>,
}

impl Staging {
    fn append(&mut self, pool: &Arc<Pool>, start: u64) -> &mut Vec<u8> {
        if !self.runs.last().is_some_and(|(owner, a, bytes)| {
            owner.serial == pool.serial && a + bytes.len() as u64 == start
        }) {
            self.runs.push((pool.clone(), start, Vec::new()));
        }
        &mut self.runs.last_mut().unwrap().2
    }
}

impl Resources {
    pub(in crate::graphics) fn begin_cpu_page(
        &mut self,
        device: &mut nvn::Device,
        _space: &SharedSpace,
        address: u64,
    ) -> Result<Option<PagePublication>, BootFault> {
        self.begin_publication(device, address, 1)
    }

    pub(in crate::graphics) fn begin_cpu_range(
        &mut self,
        device: &mut nvn::Device,
        _space: &SharedSpace,
        address: u64,
        size: u64,
    ) -> Result<Option<PagePublication>, BootFault> {
        self.begin_publication(device, address, size)
    }

    pub(in crate::graphics) fn commit_cpu_page(
        &mut self,
        space: &SharedSpace,
        ready: ReadyPage,
    ) -> Result<bool, BootFault> {
        self.coherence.commit_publication(space, ready)
    }

    pub(in crate::graphics) fn finish_cpu_publication(
        publication: PagePublication,
        owner: &SharedDevice,
        space: &SharedSpace,
        address: u64,
        size: u64,
    ) -> Result<(), BootFault> {
        Self::finish_scopes(
            publication,
            owner,
            space,
            publication::scopes([(address, size)])?,
        )
    }

    fn finish_scopes(
        mut publication: PagePublication,
        owner: &SharedDevice,
        space: &SharedSpace,
        scopes: Vec<Range<u64>>,
    ) -> Result<(), BootFault> {
        loop {
            let ready = publication.finish()?;
            let mut guest = lock_device(owner)?;
            if guest.resources.commit_cpu_page(space, ready)? {
                return Ok(());
            }
            let GuestDevice {
                resources, device, ..
            } = &mut *guest;
            let Some(next) = resources.begin_scopes(device, scopes.clone())? else {
                return Ok(());
            };
            publication = next;
        }
    }

    pub(super) fn observe<const N: usize>(
        &self,
        call: &mut Call<'_>,
        ranges: [(u64, u64); N],
        retry: bool,
    ) -> Result<bool, BootFault> {
        self.observe_spans(call, ranges, retry)
    }

    pub(super) fn observe_spans(
        &self,
        call: &mut Call<'_>,
        ranges: impl IntoIterator<Item = (u64, u64)>,
        retry: bool,
    ) -> Result<bool, BootFault> {
        let wanted = publication::scopes(ranges)?;
        if wanted
            .iter()
            .all(|scope| self.coherence.pending.range(scope.clone()).next().is_none())
        {
            return Ok(false);
        }
        let (space, native) =
            active::with_rest(|rest| (rest.space.clone(), rest.native_graphics.clone()));
        let owner = native.ok_or_else(|| fault("no native NVN device for CPU publication"))?;
        let publish = move || {
            let work = {
                let mut guest = lock_device(&owner)?;
                let GuestDevice {
                    resources, device, ..
                } = &mut *guest;
                resources.begin_scopes(device, wanted.clone())?
            };
            match work {
                Some(publication) => Self::finish_scopes(publication, &owner, &space, wanted),
                None => Ok(()),
            }
        };
        if retry {
            call.defer_host_retry(publish)?;
        } else {
            call.defer_host(move || publish().map(|()| None))?;
        }
        Ok(true)
    }
}
