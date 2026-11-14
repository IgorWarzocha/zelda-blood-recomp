//! Warm exact immutable source analyses without holding frontend State.
use super::*;
use crate::recording::PreparationAction as Action;
use std::sync::Arc;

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
            for source in self.sources {
                // Preserve decode failures for the ordinary root/compiler path.
                // Source's OnceLock shares the exact result with later consumers.
                let _ = source.analysis();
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
