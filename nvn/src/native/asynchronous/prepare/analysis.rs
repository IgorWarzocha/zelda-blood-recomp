//! Warm exact immutable source analyses without holding frontend State.
use super::*;
use crate::recording::PreparationAction as Action;
use platform::frame_trace;
use shader::native::{PacketSourceObserver, PacketSourceSample};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering::Relaxed},
};

#[must_use = "analyze and complete capture before returning the submitting guest"]
pub struct PreparationAnalysis {
    id: u64,
    preparation: Preparation,
    sources: Vec<Arc<shader::native::Source>>,
}

#[must_use = "take inherited queue inputs, then finish the owned capture outside State"]
pub struct PreparationAnalyzed {
    pub(super) id: u64,
    pub(super) preparation: Result<Preparation, Error>,
}

impl PreparationAnalysis {
    pub fn execute(self) -> PreparationAnalyzed {
        let _trace = platform::frame_trace::Span::begin(
            "packet_analysis",
            format_args!("preparation={} queue={}", self.id, self.preparation.queue),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let receipt = AnalysisReceipt::begin(self.sources.len())
                .map(|receipt| Arc::new(Mutex::new(Some(receipt))));
            let observer = receipt.as_ref().map(|receipt| {
                let receipt = receipt.clone();
                let callback: PacketSourceObserver = Arc::new(move |sample| {
                    if let Some(receipt) = &mut *receipt.lock().unwrap() {
                        receipt.record(sample);
                    }
                });
                callback
            });
            let mode = shader::native::Source::analyze_packet(self.sources, observer)
                .ok_or_else(analysis_panicked)?;
            if let Some(receipt) = receipt
                && let Some(receipt) = receipt.lock().unwrap().take()
            {
                receipt.report(self.id, self.preparation.queue, mode);
            }
            Ok(self.preparation)
        }))
        .unwrap_or_else(|_| Err(analysis_panicked()));
        PreparationAnalyzed {
            id: self.id,
            preparation: result,
        }
    }
}

fn analysis_panicked() -> Error {
    Error::Unsupported("queued source analysis panicked".into())
}

// Do not make all-game source tracing part of packet preparation. Time calls
// only inside the armed causal capture; keep the largest calls per slow packet.
const MAX_PACKETS: usize = 16;
const MAX_SOURCES: usize = 12;
const SLOW_PACKET_NS: u64 = 50_000_000;
static REPORTED: AtomicUsize = AtomicUsize::new(0);

struct AnalysisClock {
    mono: u64,
    cpu: Option<u64>,
}

impl AnalysisClock {
    fn now() -> Self {
        Self {
            mono: frame_trace::now_ns(),
            cpu: frame_trace::thread_cpu_ns(),
        }
    }

    fn wall_since(&self, start: &Self) -> Option<u64> {
        (start.mono != 0).then_some(())?;
        self.mono.checked_sub(start.mono)
    }

    fn cpu_since(&self, start: &Self) -> Option<u64> {
        self.cpu?.checked_sub(start.cpu?)
    }
}

struct SourceReceipt {
    wall_ns: u64,
    sample: PacketSourceSample,
}

struct AnalysisReceipt {
    start: AnalysisClock,
    tid: Option<u32>,
    sources: usize,
    ready: usize,
    helper_calls: usize,
    helper_cpu_ns: u64,
    helper_cpu_unknown: usize,
    rows: Vec<SourceReceipt>,
}

impl AnalysisReceipt {
    fn begin(sources: usize) -> Option<Self> {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if sources == 0
            || !*ENABLED.get_or_init(|| {
                std::env::var("ZELDA_PACKET_ANALYSIS_RECEIPTS").as_deref() == Ok("1")
            })
            || !frame_trace::active()
            || REPORTED.load(Relaxed) >= MAX_PACKETS
        {
            return None;
        }
        Some(Self {
            start: AnalysisClock::now(),
            tid: platform::thread::thread_id().ok(),
            sources,
            ready: 0,
            helper_calls: 0,
            helper_cpu_ns: 0,
            helper_cpu_unknown: 0,
            rows: Vec::with_capacity(sources.min(MAX_SOURCES)),
        })
    }

    fn record(&mut self, sample: PacketSourceSample) {
        self.ready += usize::from(sample.source_ready);
        if self.tid.zip(sample.tid).is_some_and(|(a, b)| a != b) {
            self.helper_calls += 1;
            self.helper_cpu_ns += sample.cpu_ns.unwrap_or(0);
            self.helper_cpu_unknown += usize::from(sample.cpu_ns.is_none());
        }
        if sample.begin_ns == 0 {
            return;
        };
        let Some(wall_ns) = sample.end_ns.checked_sub(sample.begin_ns) else {
            return;
        };
        let row = SourceReceipt { wall_ns, sample };
        if self.rows.len() < MAX_SOURCES {
            self.rows.push(row);
        } else if let Some(smallest) = self.rows.iter_mut().min_by_key(|row| row.wall_ns)
            && wall_ns > smallest.wall_ns
        {
            *smallest = row;
        }
    }

    fn report(mut self, preparation: u64, queue: u64, mode: &'static str) {
        let end = AnalysisClock::now();
        let Some(wall_ns) = end
            .wall_since(&self.start)
            .filter(|&ns| ns >= SLOW_PACKET_NS)
        else {
            return;
        };
        if REPORTED
            .try_update(Relaxed, Relaxed, |count| {
                (count < MAX_PACKETS).then_some(count + 1)
            })
            .is_err()
        {
            return;
        }
        self.rows.sort_unstable_by_key(|row| row.sample.ordinal);
        let cpu_ns = end.cpu_since(&self.start);
        let tid = self.tid;
        let omitted = self.sources - self.rows.len();
        eprintln!(
            "nvn.packet_analysis_receipt preparation={preparation} queue={queue} tid={tid:?} begin_ns={} end_ns={} wall_ns={wall_ns} cpu_ns={cpu_ns:?} sources={} source_ready={} omitted={omitted} mode={mode} helper_calls={} helper_cpu_ns={} helper_cpu_unknown={}",
            self.start.mono,
            end.mono,
            self.sources,
            self.ready,
            self.helper_calls,
            self.helper_cpu_ns,
            self.helper_cpu_unknown,
        );
        for row in self.rows {
            let SourceReceipt { wall_ns, sample } = row;
            let PacketSourceSample {
                ordinal,
                identity,
                tid,
                begin_ns,
                end_ns,
                cpu_ns,
                source_ready,
            } = sample;
            let ownership = if source_ready {
                "source_ready"
            } else {
                "unknown"
            };
            eprintln!(
                "nvn.packet_analysis_source preparation={preparation} queue={queue} tid={tid:?} ordinal={ordinal} source={identity:02x?} begin_ns={begin_ns} end_ns={end_ns} wall_ns={wall_ns} cpu_ns={cpu_ns:?} ownership={ownership}",
            );
        }
    }
}

impl Runtime {
    fn preparation_sources(
        &self,
        preparation: &Preparation,
    ) -> Result<Vec<Arc<shader::native::Source>>, Error> {
        let mut programs = self
            .asynchronous
            .queues
            .get(&preparation.queue)
            .and_then(|q| q.inputs.as_ref())
            .map(|v| v.programs)
            .unwrap_or([None; 8]);
        let mut seen = std::collections::HashSet::new();
        let mut sources = Vec::new();
        for (_, action) in preparation.commands.actions() {
            match action {
                Action::Program { serial, stages } => self.capture_program_binding(
                    &mut programs,
                    *serial,
                    stages.ok_or(Error::Argument)?,
                )?,
                Action::Consumer { stages, .. } => {
                    for &stage in *stages {
                        let Some(serial) = programs[stage] else {
                            continue;
                        };
                        if let Some(source) = self.native_preparation_source(serial, stage)? {
                            if seen.insert(Arc::as_ptr(&source) as usize) {
                                sources.push(source);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(sources)
    }

    pub fn take_preparation_analysis(
        &mut self,
        id: u64,
    ) -> Result<Option<PreparationAnalysis>, Error> {
        self.ensure_replay_healthy()?;
        if self.preparation_in_flight()
            // Visibility loans must commit and invoke atomically; recording
            // loans have a retained packet epoch and may proceed concurrently.
            || (self.loan_epoch.is_some()
                && self.asynchronous.recording_packet_epoch.is_none())
        {
            return Ok(None);
        }
        if self.preparation_replay_barrier(id)?.is_some() {
            return Ok(None);
        }
        let mut preparation = self
            .asynchronous
            .preparing
            .remove(&id)
            .ok_or(Error::Argument)?;
        let access = preparation.access.take().ok_or(Error::Argument)?;
        access.run(|| self.read_prepared_operands(&mut preparation.commands))??;
        let sources = self.preparation_sources(&preparation)?;
        // Close frontend/lifecycle admission and pin unseen mutations before
        // releasing State. No queued CPU pointer is read by the analysis loan.
        let epoch = self.input_capture_epoch()?;
        self.asynchronous.capturing = Some((id, epoch));
        Ok(Some(PreparationAnalysis {
            id,
            preparation,
            sources,
        }))
    }
}
