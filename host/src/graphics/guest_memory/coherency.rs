//! Guest RAM remains canonical for CPU writes. Submitted GPU writes keep
//! ownership of exact buffer bytes, protecting their enclosing native pages.
mod capture;
mod image_seed;
mod plan;
mod publication;
mod staging;
use super::super::native_backend::{SharedDevice, lock_device};
use super::{pool::Pool, raw_words::SeedRange, residency::ImagePage, *};
use crate::{active, map::SharedSpace};
use memory::{CpuSourceStamp, CpuWriteObservation, GuestAddr, PAGE_SIZE};
use publication::{PagePublication, ReadyPage};
use staging::{Payload, Staging};
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Range,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Coherence {
    stamps: BTreeMap<(u64, u64, u64), Arc<CpuSourceStamp>>,
    guards: residency::Intervals<u64>,
    versions: residency::Intervals<u64>,
    raw: residency::Intervals<Backing>,
    images: BTreeMap<u64, Vec<ImagePage>>,
    plans: plan::Plans,
    small_seeds: SmallSeeds,
}

#[derive(Clone)]
struct Backing(Arc<Pool>);
impl PartialEq for Backing {
    fn eq(&self, other: &Self) -> bool {
        self.0.serial == other.0.serial
    }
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
    // The native guard is page-wide; SDK values can be strictly smaller.
    fn canonical_operand(&self, address: u64, size: u64) -> bool {
        let page = address & !(PAGE_SIZE - 1);
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        if size == 0 || end - page > PAGE_SIZE {
            return false;
        }
        self.guards.at(page).is_some()
            && self.raw.overlaps(address..end).next().is_none()
            && self.images.get(&page).is_none_or(|row| {
                row.iter().all(|image| {
                    image
                        .parts
                        .iter()
                        .all(|part| part.cpu.end <= address || part.cpu.start >= end)
                })
            })
    }

    pub fn retire(&mut self, serial: u64) {
        self.stamps.retain(|(owner, _, _), _| *owner != serial);
        self.plans.retire(serial);
    }

    fn seed(
        &mut self,
        device: &nvn::Device,
        space: &SharedSpace,
        staged: Staging,
    ) -> Result<Option<Seed>, BootFault> {
        if staged.runs.is_empty() {
            return Ok(None);
        }
        let runs = staged
            .runs
            .into_iter()
            .map(|run| {
                let dst = run.pool.cpu_slice(run.start, run.payload.len())?;
                Ok((dst, run))
            })
            .collect::<Result<Vec<_>, BootFault>>()?;
        let work = device
            .compile(|r| {
                for (destination, run) in &runs {
                    match &run.payload {
                        Payload::Small(bytes) => r.upload_physical(destination, bytes)?,
                        Payload::Upload(source) => {
                            r.copy_physical(source, destination, source.size())?
                        }
                    }
                }
                Ok(())
            })
            .map_err(fault)?;
        Ok(Some(Seed {
            physical: runs
                .into_iter()
                .enumerate()
                .map(|(index, (s, run))| {
                    let range = s.address()..s.address() + s.size();
                    let upload = match work.raw_producer(index) {
                        Some(nvn::RawProducer::Copy { dst, upload, .. }) if dst == range => upload,
                        _ => None,
                    };
                    let small = match run.payload {
                        Payload::Small(bytes) => self.small_seeds.retain(bytes),
                        Payload::Upload(_) => None,
                    };
                    SeedRange::new(range, run.start, space, upload, run.proofs, small)
                })
                .collect(),
            work,
            stamps: staged.stamps,
        }))
    }

    fn commit_seed(&mut self, stamps: Vec<(SourceRange, Option<Arc<CpuSourceStamp>>)>) {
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
        new: &[(Range<u64>, u64)],
    ) -> Result<(), BootFault> {
        if new.is_empty() {
            return Ok(());
        }
        let guard = space
            .cpu_guard()
            .ok_or_else(|| fault("missing NVN CPU guard"))?;
        for (span, generation) in new {
            if !guard
                .release(span.start, span.end - span.start, *generation)
                .map_err(fault)?
            {
                return Err(fault(("NVN guard changed before rollback", span.start)));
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
        let _flush =
            platform::frame_trace::Span::begin("nvn_mapped_flush", format_args!("bytes={size}"));
        let space = shared_space();
        let mut staged = Staging::new(device);
        let physical = pool.cpu_slice(start, size)?.address();
        // The CPU witness alone cannot prove that the GPU kept its copy.
        let retained = aliases.cpu_seed_covers(physical..add(physical, size)?);
        let mut memory = locked_space(&space)?;
        let mut observation = memory.cpu_write_observation();
        self.capture(
            &mut memory,
            pool,
            start..add(start, size)?,
            !retained,
            &mut observation,
            &mut staged,
        )?;
        drop(memory);
        if platform::frame_trace::event_enabled("nvn_flush_capture") {
            platform::frame_trace::event(
                "nvn_flush_capture",
                format_args!(
                    "bytes={size} reused={} copied={} direct={}",
                    staged.reused_bytes,
                    staged.copied(),
                    staged.direct_bytes,
                ),
            );
        }
        if let Some(seed) = self.seed(device, &space, staged)? {
            device.submit(&[seed.work]).map_err(fault)?;
            aliases.apply_cpu_seeds(&seed.physical);
            self.commit_seed(seed.stamps);
        }
        Ok(())
    }
}

type SourceRange = (u64, u64, u64);

#[derive(Default)]
struct SmallSeeds(VecDeque<Arc<Vec<u8>>>);

impl SmallSeeds {
    fn retain(&mut self, bytes: Vec<u8>) -> Option<Weak<Vec<u8>>> {
        // Move only already-materialized scalar-sized CPU captures. The FIFO
        // owns at most 4 MiB of payload; provenance itself cannot pin it.
        if bytes.capacity() > 4 * 1024 {
            return None;
        }
        if self.0.len() == 1024 {
            self.0.pop_front();
        }
        let bytes = Arc::new(bytes);
        let weak = Arc::downgrade(&bytes);
        self.0.push_back(bytes);
        Some(weak)
    }
}

struct Seed {
    physical: Vec<SeedRange>,
    work: nvn::Program,
    stamps: Vec<(SourceRange, Option<Arc<CpuSourceStamp>>)>,
}

impl Resources {
    pub(in crate::graphics) fn canonical_operand(&self, address: u64, size: u64) -> bool {
        self.coherence.canonical_operand(address, size)
    }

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
        if wanted.iter().all(|scope| {
            self.coherence
                .guards
                .overlaps(scope.clone())
                .next()
                .is_none()
        }) {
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
