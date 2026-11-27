//! Native page faults are serviced without guest TLS or virtual-core handoff.
use super::fault;
use super::guest_memory::{NativeRawPage, NativeRawPublication, PagePublication};
use super::native_backend::{GuestDevice, SharedDevice, lock_device, try_lock_publication};
use crate::{fault::BootFault, map::SharedSpace};
use memory::{CpuGuardBroker, CpuGuardFault, CpuGuardOwner, CpuGuardProgress};
use std::{
    sync::{Arc, LazyLock, Mutex, TryLockError},
    time::Duration,
};

static DETACHED_RAW_READBACK: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_DETACHED_RAW_READBACK").as_deref() == Some("1".as_ref())
});

pub(crate) fn start_native(
    space: SharedSpace,
    device: SharedDevice,
) -> Result<Option<CpuGuardBroker>, BootFault> {
    let guard = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?
        .cpu_guard();
    let Some(guard) = guard else {
        eprintln!("host: native NVN CPU page guards unavailable");
        return Ok(None);
    };
    let (wait, raw) = {
        let guest = lock_device(&device)?;
        (
            guest.device.progress_wait().map_err(fault)?,
            guest.resources.native_raw_publication(),
        )
    };
    let broker = guard
        .start_progress(Publisher {
            space,
            device,
            wait,
            raw,
        })
        .map_err(fault)?;
    eprintln!("host: native NVN broker protects CPU-visible GPU writes");
    Ok(Some(broker))
}

struct Publisher {
    space: SharedSpace,
    device: SharedDevice,
    wait: nvn::ProgressWait,
    raw: NativeRawPublication,
}

struct Publication {
    fault: CpuGuardFault,
    phase: Phase,
    wait_value: Option<u64>,
}

enum Admission {
    Attached(Option<PagePublication>, u64),
    Raw(NativeRawPage),
}

enum Phase {
    Unadmitted,
    Admitting(Arc<Mutex<Option<Admission>>>),
    Ordinary(Option<PagePublication>, u64),
    Raw(Option<NativeRawPage>),
}

impl CpuGuardOwner for Publisher {
    type Attempt = Publication;
    type Receipt = nvn::HostObservation;
    const INDEPENDENT_PUBLICATION: bool = true;

    fn begin(&self, page: CpuGuardFault) -> Result<Publication, String> {
        let raw = self.raw.begin(page).map_err(|error| error.to_string())?;
        if raw.is_some() {
            trace_fault_site(page);
        }
        Ok(Publication {
            fault: page,
            phase: raw.map_or(Phase::Unadmitted, |page| Phase::Raw(Some(page))),
            wait_value: None,
        })
    }

    fn advance(
        &self,
        publication: &mut Publication,
    ) -> Result<CpuGuardProgress<nvn::HostObservation>, String> {
        self.advance_page(publication)
            .map_err(|error| error.to_string())
    }

    fn earlier(
        &self,
        candidate: &nvn::HostObservation,
        current: &nvn::HostObservation,
    ) -> Result<bool, String> {
        if !candidate.same_timeline(current) {
            return Err(
                "native page publications disagree on the original graphics timeline".into(),
            );
        }
        Ok(candidate.precedes(current))
    }

    fn wait(
        &self,
        receipt: &nvn::HostObservation,
        changed: &dyn Fn() -> bool,
        timeout: Duration,
    ) -> Result<(), String> {
        self.wait
            .wait_observation(receipt, changed, timeout.as_nanos() as u64)
            .map_err(|error| error.to_string())
    }

    fn interrupt(&self) {
        self.wait.interrupt();
    }
}

impl Publisher {
    fn advance_page(
        &self,
        publication: &mut Publication,
    ) -> Result<CpuGuardProgress<nvn::HostObservation>, BootFault> {
        let page = publication.fault;
        if matches!(publication.phase, Phase::Unadmitted) {
            let device = self.device.clone();
            let raw = NativeRawPublication::can_wait_for_fault_cut(page).then(|| self.raw.clone());
            let result = Arc::new(Mutex::new(None));
            publication.phase = Phase::Admitting(result.clone());
            trace(page, "admit-worker", None, false);
            return Ok(CpuGuardProgress::Admit(Box::new(move || {
                let admitted = admit_native_page(&device, raw.as_ref(), page)
                    .map_err(|error| error.to_string())?;
                *result.lock().expect("native guard admission slot poisoned") = Some(admitted);
                Ok(())
            })));
        }
        if let Phase::Admitting(result) = &publication.phase {
            let admitted = result
                .lock()
                .expect("native guard admission slot poisoned")
                .take()
                .ok_or_else(|| fault("native guard admission did not return its result"))?;
            publication.phase = match admitted {
                Admission::Attached(work, bytes) => Phase::Ordinary(work, bytes),
                Admission::Raw(raw) => Phase::Raw(Some(raw)),
            };
        }
        let receipt = match &mut publication.phase {
            Phase::Ordinary(Some(work), _) => work.pending_native_receipt()?,
            Phase::Raw(Some(work)) => self.raw.pending_receipt(work)?,
            _ => return Ok(CpuGuardProgress::Ready),
        };
        if let Some(receipt) = receipt {
            let value = receipt.value();
            if publication.wait_value.replace(value) != Some(value) {
                trace(publication.fault, "wait", Some(value), false);
            }
            return Ok(CpuGuardProgress::Waiting(receipt));
        }
        let value = publication.wait_value;
        if let Phase::Raw(work) = &mut publication.phase {
            let work = work.take().unwrap();
            work.finish_ready()?;
            trace(page, "raw-ready", value, false);
            if let Some(mut memory) = try_space(&self.space)? {
                let committed = self.raw.commit(&mut memory, work)?;
                trace(page, "raw-inline", value, committed);
                return Ok(if committed {
                    CpuGuardProgress::Ready
                } else {
                    CpuGuardProgress::Retry
                });
            }
            let space = self.space.clone();
            let raw = self.raw.clone();
            trace(page, "raw-enqueue", value, false);
            return Ok(CpuGuardProgress::PublishIndependent(Box::new(move || {
                trace(page, "raw-worker-start", value, false);
                let mut memory = space.lock().map_err(|_| "poisoned memory")?;
                trace(page, "raw-space-acquired", value, false);
                let committed = raw
                    .commit(&mut memory, work)
                    .map_err(|error| error.to_string())?;
                trace(page, "raw-worker", value, committed);
                Ok(())
            })));
        }
        let Phase::Ordinary(work, bytes) = &mut publication.phase else {
            unreachable!("native guard admission resolved before polling");
        };
        let work = work.take().unwrap();
        if work.inline_direct()
            && let Some(mut guest) = try_lock_publication(&self.device)?
            && let Some(mut memory) = try_space(&self.space)?
        {
            let ready = work.finish_ready()?;
            let committed = guest.resources.commit_cpu_page_under(&mut memory, ready)?;
            trace(page, "inline", value, committed);
            return Ok(if committed {
                CpuGuardProgress::Ready
            } else {
                CpuGuardProgress::Retry
            });
        }
        let work = if !page.write && *DETACHED_RAW_READBACK {
            match work.into_ready_raw() {
                Ok(work) => {
                    let space = self.space.clone();
                    let raw = self.raw.clone();
                    let traced = platform::frame_trace::event_enabled("nvn_fault_publication");
                    let offered_ns = traced.then(platform::frame_trace::now_ns);
                    let batch = traced.then(|| work.batch()).flatten();
                    let route = if work.direct() {
                        "direct-independent"
                    } else {
                        "dma-independent"
                    };
                    if traced {
                        let enqueue = if work.direct() {
                            "direct-independent-enqueue"
                        } else {
                            "dma-independent-enqueue"
                        };
                        trace(page, enqueue, batch, false);
                    }
                    return Ok(CpuGuardProgress::PublishIndependent(Box::new(move || {
                        let worker_start_ns = traced.then(platform::frame_trace::now_ns);
                        let (committed, written_pages, stage_space_ns) = raw
                            .commit_ready_raw(&space, work, traced)
                            .map_err(|error| error.to_string())?;
                        let (stage_ready_ns, space_acquired_ns) =
                            stage_space_ns.map_or((None, None), |(a, b)| (Some(a), Some(b)));
                        platform::frame_trace::event(
                            "nvn_fault_publication",
                            format_args!(
                                "page={} generation={} route={route} pending={batch:?} committed={committed} fault_tid={} fault_offset={} write=false published_pages={written_pages} offered_ns={offered_ns:?} worker_start_ns={worker_start_ns:?} stage_ready_ns={stage_ready_ns:?} space_acquired_ns={space_acquired_ns:?}",
                                page.address, page.generation, page.tid, page.offset,
                            ),
                        );
                        Ok(())
                    })));
                }
                Err(original) => original,
            }
        } else {
            work
        };
        let bytes = *bytes;
        let space = self.space.clone();
        let device = self.device.clone();
        Ok(CpuGuardProgress::Work(Box::new(move || {
            let _work = platform::frame_trace::Span::begin(
                "nvn_native_page_publish",
                format_args!(
                    "page={} generation={} fault_tid={} bytes={bytes}",
                    page.address, page.generation, page.tid
                ),
            );
            let result = (|| {
                let ready = work.finish_ready()?;
                let lock = platform::frame_trace::Span::begin(
                    "nvn_native_page_device_wait",
                    format_args!(
                        "page={} generation={} fault_tid={}",
                        page.address, page.generation, page.tid
                    ),
                );
                let mut guest = lock_device(&device)?;
                drop(lock);
                let commit = platform::frame_trace::Span::begin(
                    "nvn_native_page_commit",
                    format_args!(
                        "page={} generation={} fault_tid={}",
                        page.address, page.generation, page.tid
                    ),
                );
                let committed = guest.resources.commit_cpu_page(&space, ready)?;
                drop(commit);
                trace(page, "worker", value, committed);
                Ok::<_, BootFault>(())
            })();
            result.map_err(|error| error.to_string())
        })))
    }
}

fn try_space(
    space: &SharedSpace,
) -> Result<Option<std::sync::MutexGuard<'_, memory::AddressSpace>>, BootFault> {
    match space.try_lock() {
        Ok(memory) => Ok(Some(memory)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Poisoned(_)) => Err(BootFault::Poisoned { what: "memory" }),
    }
}

fn trace(page: CpuGuardFault, route: &str, pending: Option<u64>, committed: bool) {
    platform::frame_trace::event(
        "nvn_fault_publication",
        format_args!(
            "page={} generation={} route={route} pending={pending:?} committed={committed} fault_tid={} fault_offset={} write={}",
            page.address, page.generation, page.tid, page.offset, page.write,
        ),
    );
}

fn admit_native_page(
    native: &SharedDevice,
    raw: Option<&NativeRawPublication>,
    page: CpuGuardFault,
) -> Result<Admission, BootFault> {
    let address = page.address;
    let _admit = platform::frame_trace::Span::begin(
        "nvn_native_page_admit",
        format_args!(
            "page={address} generation={} write={} fault_tid={} max_bytes={}",
            page.generation, page.write, page.tid, page.max_bytes
        ),
    );
    let (work, bytes) = {
        let mut guest = if let Some(raw) = raw {
            match try_lock_publication(native)? {
                Some(guest) => guest,
                None => {
                    if let Some(work) = raw.wait_for_fault_cut(page)? {
                        trace_fault_site(page);
                        return Ok(Admission::Raw(work));
                    }
                    lock_device(native)?
                }
            }
        } else {
            lock_device(native)?
        };
        let GuestDevice {
            device, resources, ..
        } = &mut *guest;
        resources.begin_cpu_fault(device, page)?
    };
    let work = if let Some(work) = work {
        trace_fault_site(page);
        match work.into_native_raw(page) {
            Ok(raw) => {
                trace(page, "admitted-raw", None, false);
                return Ok(Admission::Raw(raw));
            }
            Err(original) => Some(original),
        }
    } else {
        None
    };
    Ok(Admission::Attached(work, bytes))
}

fn trace_fault_site(page: CpuGuardFault) {
    if platform::frame_trace::event_enabled("nvn_fault_site") {
        let address = page.address;
        let site = std::fs::read_to_string(format!("/proc/self/task/{}/syscall", page.tid))
            .ok()
            .and_then(|status| {
                let mut fields = status.split_whitespace();
                if fields.next()? != "-1" {
                    return None;
                }
                fields.next()?; // saved stack pointer
                let pc = u64::from_str_radix(fields.next()?.strip_prefix("0x")?, 16).ok()?;
                let module = platform::host::module_of(platform::Address::from_raw(pc)).ok()??;
                Some((module.name, pc.checked_sub(module.base.raw())?))
            });
        platform::frame_trace::event(
            "nvn_fault_site",
            format_args!(
                "page={address} offset={} write={} tid={} site={site:?}",
                page.offset, page.write, page.tid
            ),
        );
    }
}
