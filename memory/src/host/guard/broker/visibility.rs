//! Check each page head independently while owned materialisation runs elsewhere.
use super::{
    CpuGuard, CpuGuardFault, CpuGuardProgress,
    observation::Observations,
    progress::{Queue, Work},
};
use crate::host::guard_linux::Event;
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(super) type Callback = dyn Fn(CpuGuardFault) -> Result<CpuGuardProgress, String> + Send + Sync;
const VISIBILITY_TIMEOUT: Duration = Duration::from_secs(30);

struct Attempt {
    generation: Option<u64>,
    max_bytes: u64,
    started: Instant,
}

struct Pending {
    event: Event,
    attempt: Option<Attempt>,
    materialising: bool,
}

enum Progress {
    Complete,
    Pending,
    Retry,
    Work(Work),
}

pub(super) fn run(
    guard: CpuGuard,
    stop: Arc<AtomicBool>,
    queue: Arc<Queue>,
    callback: Arc<Callback>,
    work: mpsc::Sender<(u64, Work)>,
) -> io::Result<()> {
    let mut pages: BTreeMap<u64, VecDeque<Pending>> = BTreeMap::new();
    let mut observations = Observations::default();
    while !stop.load(Ordering::Acquire) {
        // Snapshot before admission so source notifications racing a Pending
        // result cannot be lost between the check and the condvar wait.
        let (observed, incoming, completed) = queue.take()?;
        for event in incoming {
            pages.entry(event.address).or_default().push_back(Pending {
                event,
                attempt: None,
                materialising: false,
            });
        }
        for address in completed {
            let pending = pages
                .get_mut(&address)
                .and_then(|events| events.front_mut())
                .filter(|pending| pending.materialising)
                .ok_or_else(|| io::Error::other("native materialisation lost its page owner"))?;
            pending.materialising = false;
        }
        let mut progressed = false;
        for (&address, events) in &mut pages {
            let Some(pending) = events.front_mut() else {
                continue;
            };
            if pending.materialising {
                continue;
            }
            match poll(&guard, &queue, &mut observations, pending, &*callback)? {
                Progress::Complete => {
                    events.pop_front();
                    queue.finish(address)?;
                    progressed = true;
                }
                Progress::Retry => progressed = true,
                Progress::Pending => {}
                Progress::Work(body) => {
                    pending.materialising = true;
                    work.send((address, body))
                        .map_err(|_| io::Error::other("native materialisation worker stopped"))?;
                }
            }
        }
        pages.retain(|_, events| !events.is_empty());
        if progressed {
            continue;
        }
        let timeout = pages
            .values()
            .filter_map(|events| events.front())
            .filter(|pending| !pending.materialising)
            .filter_map(|pending| pending.attempt.as_ref())
            .map(|attempt| VISIBILITY_TIMEOUT.saturating_sub(attempt.started.elapsed()))
            .min();
        if stop.load(Ordering::Acquire) {
            break;
        }
        queue.wait(observed, timeout)?;
    }
    // Dropping the sole sender drains every accepted body before the owned
    // execution thread exits; shutdown never drops a lent renderer/work owner.
    Ok(())
}

fn poll(
    guard: &CpuGuard,
    queue: &Queue,
    observations: &mut Observations,
    pending: &mut Pending,
    callback: &Callback,
) -> io::Result<Progress> {
    if pending.attempt.is_none() {
        let (generation, max_bytes) = observations.select(guard, queue, &pending.event)?;
        pending.attempt = Some(Attempt {
            generation,
            max_bytes,
            started: Instant::now(),
        });
    }
    let attempt = pending.attempt.as_ref().expect("admitted native fault");
    let generation = attempt.generation;
    if let Some(generation) = generation {
        let fault = CpuGuardFault {
            offset: pending.event.offset,
            tid: pending.event.tid,
            address: pending.event.address,
            generation,
            write: pending.event.write,
            max_bytes: attempt.max_bytes,
        };
        match callback(fault).map_err(io::Error::other)? {
            CpuGuardProgress::Ready => {}
            CpuGuardProgress::Pending => {
                if attempt.started.elapsed() >= VISIBILITY_TIMEOUT {
                    return Err(io::Error::other(format!(
                        "native page visibility stalled: {fault:?}"
                    )));
                }
                return Ok(Progress::Pending);
            }
            CpuGuardProgress::Work(body) => return Ok(Progress::Work(body)),
        }
    }
    let mut state = guard.state()?;
    if state.pages.generation(pending.event.address) != generation {
        // Keep the original attempt and its deadline until it is Ready. Only
        // then can a newer guard begin its own publication attempt.
        pending.attempt = None;
        return Ok(Progress::Retry);
    }
    guard.finish_event(&mut state, &pending.event)?;
    Ok(Progress::Complete)
}

pub(super) fn materialise(queue: Arc<Queue>, work: mpsc::Receiver<(u64, Work)>) -> io::Result<()> {
    for (address, body) in work {
        body().map_err(io::Error::other)?;
        queue.complete(address)?;
    }
    Ok(())
}
