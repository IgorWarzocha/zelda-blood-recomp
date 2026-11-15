//! Per-turn eligibility facts, not guessed future readiness or guest progress.
use super::*;

#[derive(Default)]
pub(super) struct Evidence {
    pub attempts: usize,
    pub deferred: usize,
    pub unavailable: usize,
    pub synchronization: usize,
    pub engines: usize,
    pub stop: Option<&'static str>,
    pub first_missing: Option<String>,
}

impl Evidence {
    pub fn observe(&mut self, result: Result<(), Error>) -> Option<Arc<AtomicBool>> {
        self.attempts += 1;
        match result {
            Err(error) if error.native_compilation_pending().is_some() => {
                self.deferred += 1;
                error.native_compilation_pending().cloned()
            }
            Err(error) => {
                self.unavailable += 1;
                self.missing(error);
                None
            }
            Ok(()) => None,
        }
    }

    pub fn missing(&mut self, error: Error) {
        if self.first_missing.is_none() {
            self.first_missing = Some(format!("{error:?}"));
        }
    }
}
