//! Analyze the immutable sources of one real packet before its original capture.
use super::*;
use platform::frame_trace;
use std::{collections::HashSet, time::Duration};

const HEADROOM_INTERVAL: Duration = Duration::from_millis(25);

type Work = (usize, Arc<Source>);
pub type PacketSourceObserver = Arc<dyn Fn(PacketSourceSample) + Send + Sync>;

pub struct PacketSourceSample {
    pub ordinal: usize,
    pub identity: [u8; 32],
    pub tid: Option<u32>,
    pub begin_ns: u64,
    pub end_ns: u64,
    pub cpu_ns: Option<u64>,
    pub source_ready: bool,
}

fn analyze((ordinal, source): Work, observer: Option<&PacketSourceObserver>) {
    let start = observer.map(|_| {
        (
            source.analysis_result_ready(),
            frame_trace::now_ns(),
            frame_trace::thread_cpu_ns(),
        )
    });
    // A decode error stays in the exact Source's ordinary result slot; packet
    // capture still applies its original conservative fallback.
    let _ = source.analysis();
    if let Some(observer) = observer
        && let Some((source_ready, begin_ns, cpu)) = start
    {
        let end_ns = frame_trace::now_ns();
        let cpu_ns = frame_trace::thread_cpu_ns()
            .zip(cpu)
            .and_then(|(end, begin)| end.checked_sub(begin));
        observer(PacketSourceSample {
            ordinal,
            identity: source.identity(),
            tid: platform::thread::thread_id().ok(),
            begin_ns,
            end_ns,
            cpu_ns,
            source_ready,
        });
    }
}

fn has_headroom() -> bool {
    let required = platform::memory::CompilationPermit::driver_headroom(0);
    platform::memory::memory_headroom().is_some_and(|pressure| pressure.available_bytes >= required)
}

struct Pending {
    independent: VecDeque<Work>,
    // Only the caller takes this tail, after independent work has been claimed.
    // Existing speculative producers finish outside both locks.
    tail: VecDeque<Work>,
    helpers: usize,
    remaining_admissions: usize,
    cancelled: bool,
}

pub(super) struct Demand {
    pending: Mutex<Pending>,
    finished: Condvar,
    observer: Option<PacketSourceObserver>,
}

impl Demand {
    pub(super) fn admit_helper(&self) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if pending.cancelled || pending.remaining_admissions == 0 || pending.independent.is_empty()
        {
            return false;
        }
        pending.remaining_admissions -= 1;
        pending.helpers += 1;
        true
    }

    pub(super) fn help(&self) {
        self.run(false);
        let mut pending = self.pending.lock().unwrap();
        pending.helpers -= 1;
        self.finished.notify_one();
    }

    fn run(&self, caller: bool) {
        let mut last_headroom: Option<Instant> = None;
        loop {
            // Probe before claiming work, but do not read system/cgroup files
            // for every cheap or already-shared Source in a large packet.
            if !caller && last_headroom.is_none_or(|last| last.elapsed() >= HEADROOM_INTERVAL) {
                if !has_headroom() {
                    // The caller drains the work we did not claim.
                    return;
                }
                last_headroom = Some(Instant::now());
            }
            let work = {
                let mut pending = self.pending.lock().unwrap();
                if pending.cancelled {
                    return;
                }
                pending
                    .independent
                    .pop_front()
                    .or_else(|| caller.then(|| pending.tail.pop_front()).flatten())
            };
            let Some(work) = work else { return };
            // No panic from analysis may strand a helper reservation or let
            // capture continue. Stop claiming and drain already-started calls.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                analyze(work, self.observer.as_ref());
            }))
            .is_err()
            {
                self.pending.lock().unwrap().cancelled = true;
                return;
            }
        }
    }

    fn join(&self, cancel: bool) -> bool {
        let mut pending = self.pending.lock().unwrap();
        pending.cancelled |= cancel;
        while pending.helpers != 0 {
            pending = self.finished.wait(pending).unwrap();
        }
        !pending.cancelled
    }
}

struct Lease<'a> {
    pool: &'a Pool,
    demand: Arc<Demand>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        // Never drain with the pool lock held: older jobs need it to retire.
        self.demand.join(true);
        self.pool.queue.lock().unwrap().demand = None;
        self.pool.wake.notify_all();
    }
}

impl Pool {
    fn demand(
        &self,
        sources: Vec<Arc<Source>>,
        observer: Option<PacketSourceObserver>,
        helpers: usize,
    ) -> Result<Lease<'_>, Vec<Arc<Source>>> {
        let mut queue = self.queue.lock().unwrap();
        if queue.demand.is_some() {
            return Err(sources);
        }
        let mut independent = VecDeque::new();
        let mut tail = VecDeque::new();
        let mut claimed = HashSet::new();
        for (ordinal, source) in sources.into_iter().enumerate() {
            let identity = source.identity();
            if source.analysis_result_ready() || queue.running.contains(&identity) {
                tail.push_back((ordinal, source));
            } else {
                claimed.insert(identity);
                independent.push_back((ordinal, source));
            }
        }
        // Supersede exact unstarted speculative jobs, without touching other
        // predictions or evicting an active producer of the same cache entry.
        if !claimed.is_empty() {
            for job in std::mem::take(&mut queue.jobs) {
                if claimed.contains(&job.identity) {
                    queue.bytes -= job.bytes;
                    queue.forget_job(&job);
                    queue.superseded += 1;
                } else {
                    queue.jobs.push_back(job);
                }
            }
        }
        let demand = Arc::new(Demand {
            pending: Mutex::new(Pending {
                independent,
                tail,
                helpers: 0,
                remaining_admissions: helpers,
                cancelled: false,
            }),
            finished: Condvar::new(),
            observer,
        });
        queue.demand = Some(demand.clone());
        self.wake.notify_all();
        Ok(Lease { pool: self, demand })
    }
}

impl Source {
    /// None is an analysis panic, not an ordinary decoded-source error. Keep
    /// each original Source owner and finish every call before input capture.
    pub fn analyze_packet(
        sources: Vec<Arc<Source>>,
        observer: Option<PacketSourceObserver>,
    ) -> Option<&'static str> {
        static SERIAL: OnceLock<bool> = OnceLock::new();
        let mut sources = sources;
        if sources.len() >= 2
            && !*SERIAL
                .get_or_init(|| std::env::var("ZELDA_PACKET_ANALYSIS_SERIAL").as_deref() == Ok("1"))
            && let Some(pool) = POOL.get()
        {
            // The caller is also a participant. Do not start a new pool or
            // exceed the configured worker capacity on a small CPU envelope.
            let helpers = pool
                .workers
                .load(Ordering::Acquire)
                .saturating_sub(1)
                .min(3) as usize;
            if helpers != 0
                && sources
                    .iter()
                    .filter(|source| !source.analysis_result_ready())
                    .take(2)
                    .count()
                    == 2
                && has_headroom()
            {
                match pool.demand(sources, observer.clone(), helpers) {
                    Ok(lease) => {
                        lease.demand.run(true);
                        return lease.demand.join(false).then_some("cohort");
                    }
                    Err(returned) => sources = returned,
                }
            }
        }
        for work in sources.into_iter().enumerate() {
            analyze(work, observer.as_ref());
        }
        Some("serial")
    }
}
