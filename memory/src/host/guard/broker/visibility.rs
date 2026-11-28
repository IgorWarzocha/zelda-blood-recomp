//! Check each page head independently while owned materialisation runs elsewhere.
use super::{
    CpuGuard, CpuGuardFault, CpuGuardOwner, CpuGuardProgress, PAGE_SIZE,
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

const VISIBILITY_TIMEOUT: Duration = Duration::from_secs(30);

struct Attempt<T> {
    generation: Option<u64>,
    max_bytes: u64,
    started: Instant,
    publication: Option<T>,
    recheck: bool,
}

struct Pending<T> {
    event: Event,
    attempt: Option<Attempt<T>>,
    worker: Option<Worker>,
    original_page_only: bool,
}

enum Progress<R> {
    Complete,
    Waiting(R),
    Retry,
    Work(Worker, Work),
}

#[derive(Clone, Copy)]
enum Worker {
    Admit,
    Publish,
    Independent,
}

type Job = (u64, Work);

/// Each lane has one execution credit. Ready jobs retain their original page
/// heads and do not stall the visibility loop.
#[derive(Default)]
struct Lane {
    ready: VecDeque<Job>,
    active: Option<u64>,
    send: Option<mpsc::SyncSender<Job>>,
}

impl Lane {
    fn offer(&mut self) -> io::Result<()> {
        if self.active.is_none()
            && let Some(job) = self.ready.pop_front()
        {
            let address = job.0;
            self.send
                .as_ref()
                .ok_or_else(|| io::Error::other("native page lane not installed"))?
                .try_send(job)
                .map_err(|_| io::Error::other("native page lane lost its credit"))?;
            self.active = Some(address);
        }
        Ok(())
    }

    fn complete(&mut self, address: u64) -> io::Result<()> {
        if self.active.take() != Some(address) {
            return Err(io::Error::other("native page lane lost its page owner"));
        }
        Ok(())
    }

    fn drain(self) -> io::Result<()> {
        if let Some(send) = self.send {
            for job in self.ready {
                // The receiver finishes before exit and the channel stays bounded.
                send.send(job)
                    .map_err(|_| io::Error::other("native page worker stopped"))?;
            }
        }
        Ok(())
    }
}

pub(super) fn run<O: CpuGuardOwner>(
    guard: CpuGuard,
    stop: Arc<AtomicBool>,
    queue: Arc<Queue>,
    owner: Arc<O>,
    admit: mpsc::SyncSender<Job>,
    work: mpsc::SyncSender<Job>,
    independent: Option<mpsc::SyncSender<Job>>,
) -> io::Result<()> {
    let mut pages: BTreeMap<u64, VecDeque<Pending<O::Attempt>>> = BTreeMap::new();
    let mut observations = Observations::default();
    let mut admission = Lane {
        send: Some(admit),
        ..Lane::default()
    };
    let mut publication = Lane {
        send: Some(work),
        ..Lane::default()
    };
    let mut independent = Lane {
        send: independent,
        ..Lane::default()
    };
    while !stop.load(Ordering::Acquire) {
        // Snapshot before admission so source notifications racing a Pending
        // result cannot be lost between the check and the condvar wait.
        let (observed, incoming, completed) = queue.take()?;
        for event in incoming {
            pages.entry(event.address).or_default().push_back(Pending {
                event,
                attempt: None,
                worker: None,
                original_page_only: false,
            });
        }
        for address in completed {
            let pending = pages
                .get_mut(&address)
                .and_then(|events| events.front_mut())
                .ok_or_else(|| io::Error::other("native materialisation lost its page owner"))?;
            match pending.worker.take() {
                Some(Worker::Admit) => admission.complete(address)?,
                Some(Worker::Publish) => {
                    publication.complete(address)?;
                    pending.retry_original();
                }
                Some(Worker::Independent) => {
                    independent.complete(address)?;
                    pending.retry_original();
                }
                None => {
                    return Err(io::Error::other(
                        "native page worker had no pending attempt",
                    ));
                }
            }
        }
        admission.offer()?;
        publication.offer()?;
        independent.offer()?;
        let mut progressed = false;
        let mut earliest = None;
        for (&address, events) in &mut pages {
            let Some(pending) = events.front_mut() else {
                continue;
            };
            if pending.worker.is_some() {
                continue;
            }
            match poll(&guard, &queue, &mut observations, pending, &*owner)? {
                Progress::Complete => {
                    events.pop_front();
                    queue.finish(address)?;
                    progressed = true;
                }
                Progress::Retry => progressed = true,
                Progress::Waiting(receipt) => {
                    if match earliest.as_ref() {
                        None => true,
                        Some(current) => {
                            owner.earlier(&receipt, current).map_err(io::Error::other)?
                        }
                    } {
                        earliest = Some(receipt);
                    }
                }
                Progress::Work(kind, body) => {
                    pending.worker = Some(kind);
                    let lane = match kind {
                        Worker::Admit => &mut admission,
                        Worker::Publish => &mut publication,
                        Worker::Independent => &mut independent,
                    };
                    lane.ready.push_back((address, body));
                    lane.offer()?;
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
            .filter(|pending| pending.worker.is_none())
            .filter_map(|pending| pending.attempt.as_ref())
            .map(|attempt| VISIBILITY_TIMEOUT.saturating_sub(attempt.started.elapsed()))
            .min();
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Some(receipt) = earliest {
            owner
                .wait(
                    &receipt,
                    &|| queue.changed(observed),
                    timeout.unwrap_or(VISIBILITY_TIMEOUT),
                )
                .map_err(io::Error::other)?;
        } else {
            queue.wait(observed, timeout)?;
        }
    }
    // Receivers drain before shutdown drops any execution owner.
    admission.drain()?;
    publication.drain()?;
    independent.drain()
}

impl<T> Pending<T> {
    fn retry_original(&mut self) {
        self.original_page_only = true;
        if let Some(attempt) = &mut self.attempt {
            attempt.max_bytes = PAGE_SIZE;
            attempt.publication = None;
            attempt.recheck = true;
        }
    }
}

fn poll<O: CpuGuardOwner>(
    guard: &CpuGuard,
    queue: &Queue,
    observations: &mut Observations,
    pending: &mut Pending<O::Attempt>,
    owner: &O,
) -> io::Result<Progress<O::Receipt>> {
    if pending.attempt.is_none() {
        let (generation, max_bytes) = observations.select(guard, queue, &pending.event)?;
        pending.attempt = Some(Attempt {
            generation,
            max_bytes: if pending.original_page_only {
                PAGE_SIZE
            } else {
                max_bytes
            },
            started: Instant::now(),
            publication: None,
            recheck: false,
        });
    }
    let attempt = pending.attempt.as_mut().expect("admitted native fault");
    let generation = attempt.generation;
    if std::mem::take(&mut attempt.recheck)
        && guard.state()?.pages.generation(pending.event.address) != generation
    {
        pending.attempt = None;
        return Ok(Progress::Retry);
    }
    if let Some(generation) = generation {
        let fault = CpuGuardFault {
            offset: pending.event.offset,
            tid: pending.event.tid,
            address: pending.event.address,
            generation,
            write: pending.event.write,
            max_bytes: attempt.max_bytes,
        };
        if attempt.publication.is_none() {
            attempt.publication = Some(owner.begin(fault).map_err(io::Error::other)?);
        }
        let progress = owner
            .advance(attempt.publication.as_mut().unwrap())
            .map_err(io::Error::other)?;
        if !matches!(progress, CpuGuardProgress::Ready)
            && attempt.started.elapsed() >= VISIBILITY_TIMEOUT
        {
            return Err(io::Error::other(format!(
                "native page visibility stalled: {fault:?}"
            )));
        }
        match progress {
            CpuGuardProgress::Ready => {}
            CpuGuardProgress::Waiting(receipt) => return Ok(Progress::Waiting(receipt)),
            CpuGuardProgress::Retry => {
                pending.retry_original();
                return Ok(Progress::Retry);
            }
            CpuGuardProgress::Admit(body) => return Ok(Progress::Work(Worker::Admit, body)),
            CpuGuardProgress::Work(body) => return Ok(Progress::Work(Worker::Publish, body)),
            CpuGuardProgress::PublishIndependent(body) => {
                return Ok(Progress::Work(Worker::Independent, body));
            }
        }
    }
    let mut state = guard.state()?;
    if state.pages.generation(pending.event.address) != generation {
        // Keep the original attempt and its deadline until it is Ready. Only
        // then can a newer guard begin its own publication attempt.
        pending.original_page_only = true;
        pending.attempt = None;
        return Ok(Progress::Retry);
    }
    guard.finish_event(&mut state, &pending.event)?;
    Ok(Progress::Complete)
}

pub(super) fn materialise(queue: Arc<Queue>, work: mpsc::Receiver<Job>) -> io::Result<()> {
    for (address, body) in work {
        body().map_err(io::Error::other)?;
        queue.complete(address)?;
    }
    Ok(())
}

// Predict bounded observations without substituting for GPU publication.
const STREAM_BYTES: u64 = 8 << 20;

struct Observation {
    start: u64,
    end: u64,
    generation: u64,
    write: bool,
}

#[derive(Default)]
struct Observations {
    previous: BTreeMap<u32, Observation>,
    runs: u64,
    pages: u64,
}

impl Observations {
    fn select(
        &mut self,
        guard: &CpuGuard,
        queue: &Queue,
        event: &Event,
    ) -> io::Result<(Option<u64>, u64)> {
        let state = guard.state()?;
        let start = event.address;
        let Some((_, limit, generation)) = state.pages.generation_run(start) else {
            return Ok((None, PAGE_SIZE));
        };
        let previous = self
            .previous
            .get(&event.tid)
            .filter(|prior| prior.generation == generation && prior.write == event.write);
        let sequential = previous.is_some_and(|p| p.start < start && start <= p.end);
        // A retry of the same blocked instruction keeps its original hint.
        let retry = previous.filter(|p| p.start == start);
        let window = CpuGuardFault::OBSERVATION_WINDOW_BYTES;
        let end = if sequential || retry.is_some() {
            // A native reader returned at the end of an entire observation
            // window. Let the actual resource owner check whether a single
            // contiguous producer can supply the remainder in one transfer.
            let bytes = if !event.write
                && previous.is_some_and(|p| p.end == start && p.end - p.start >= window)
            {
                STREAM_BYTES
            } else {
                window
            };
            let end = retry.map_or_else(|| start.saturating_add(bytes), |p| p.end);
            let end = limit.min(end);
            queue.unqueued_end(start + PAGE_SIZE, end)?
        } else {
            start + PAGE_SIZE
        };
        if retry.is_none() {
            self.previous.insert(
                event.tid,
                Observation {
                    start,
                    end,
                    generation,
                    write: event.write,
                },
            );
            if end - start > PAGE_SIZE {
                self.runs += 1;
                self.pages += (end - start) / PAGE_SIZE;
                if self.runs.is_power_of_two() {
                    eprintln!(
                        "memory: native GPU fault observation hints runs={} pages={}",
                        self.runs, self.pages
                    );
                }
            }
        }
        Ok((Some(generation), end - start))
    }
}
