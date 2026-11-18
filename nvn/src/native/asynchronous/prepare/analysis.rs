//! Warm exact immutable source analyses without holding frontend State.
use super::*;
use crate::recording::PreparationAction as Action;
use platform::frame_trace;
use std::sync::{
    Arc, OnceLock,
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
            let mut receipt = AnalysisReceipt::begin(self.sources.len());
            for (ordinal, source) in self.sources.into_iter().enumerate() {
                let observation = receipt.as_ref().map(|_| SourceObservation::begin(&source));
                // Preserve decode failures for the ordinary root/compiler path.
                // Source's OnceLock shares the exact result with later consumers.
                let _ = source.analysis();
                if let (Some(receipt), Some(observation)) = (&mut receipt, observation) {
                    receipt.record(ordinal, &source, observation);
                }
            }
            if let Some(receipt) = receipt {
                receipt.report(self.id, self.preparation.queue);
            }
            self.preparation
        }))
        .map_err(|_| Error::Unsupported("queued source analysis panicked".into()));
        PreparationAnalyzed {
            id: self.id,
            preparation: result,
        }
    }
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

struct SourceObservation {
    start: AnalysisClock,
    ready: bool,
}

impl SourceObservation {
    fn begin(source: &shader::native::Source) -> Self {
        Self {
            ready: source.analysis_result_ready(),
            start: AnalysisClock::now(),
        }
    }
}

struct SourceReceipt {
    ordinal: usize,
    identity: [u8; 32],
    begin_ns: u64,
    end_ns: u64,
    wall_ns: u64,
    cpu_ns: Option<u64>,
    ready: bool,
}

struct AnalysisReceipt {
    start: AnalysisClock,
    sources: usize,
    ready: usize,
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
            sources,
            ready: 0,
            rows: Vec::with_capacity(sources.min(MAX_SOURCES)),
        })
    }

    fn record(
        &mut self,
        ordinal: usize,
        source: &shader::native::Source,
        observation: SourceObservation,
    ) {
        let end = AnalysisClock::now();
        self.ready += usize::from(observation.ready);
        let Some(wall_ns) = end.wall_since(&observation.start) else {
            return;
        };
        let row = || SourceReceipt {
            ordinal,
            identity: source.identity(),
            begin_ns: observation.start.mono,
            end_ns: end.mono,
            wall_ns,
            cpu_ns: end.cpu_since(&observation.start),
            ready: observation.ready,
        };
        if self.rows.len() < MAX_SOURCES {
            self.rows.push(row());
        } else if let Some(smallest) = self.rows.iter_mut().min_by_key(|row| row.wall_ns)
            && wall_ns > smallest.wall_ns
        {
            *smallest = row();
        }
    }

    fn report(mut self, preparation: u64, queue: u64) {
        let end = AnalysisClock::now();
        let Some(wall_ns) = end
            .wall_since(&self.start)
            .filter(|&ns| ns >= SLOW_PACKET_NS)
        else {
            return;
        };
        if REPORTED
            .fetch_update(Relaxed, Relaxed, |count| {
                (count < MAX_PACKETS).then_some(count + 1)
            })
            .is_err()
        {
            return;
        }
        self.rows.sort_unstable_by_key(|row| row.ordinal);
        let cpu_ns = end.cpu_since(&self.start);
        let tid = platform::thread::thread_id().ok();
        let omitted = self.sources - self.rows.len();
        eprintln!(
            "nvn.packet_analysis_receipt preparation={preparation} queue={queue} tid={tid:?} begin_ns={} end_ns={} wall_ns={wall_ns} cpu_ns={cpu_ns:?} sources={} source_ready={} omitted={omitted}",
            self.start.mono, end.mono, self.sources, self.ready,
        );
        for row in self.rows {
            let SourceReceipt {
                ordinal,
                identity,
                begin_ns,
                end_ns,
                wall_ns,
                cpu_ns,
                ready,
            } = row;
            let ownership = if ready { "source_ready" } else { "unknown" };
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
            .program_bindings
            .get(&preparation.queue)
            .copied()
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
            || (self.asynchronous.in_flight.is_some()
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
