//! Logical admission lifetimes, including fair priority and one file-reclaim probe.
use super::*;

#[derive(Debug)]
pub struct DriverAdmissionRequest {
    estimate: u64,
    bounded: bool,
    driver: Option<driver::Work>,
    required_ticket: Option<driver::Ticket>,
    wait_generation: Option<u64>,
    file_reclaimed: bool,
    finished: bool,
}

impl DriverAdmissionRequest {
    pub fn new(words: usize) -> Self {
        Self::for_pipeline(words, DriverKind::Unspecified, 1, true)
    }

    /// Scheduling phase does not change the heap expansion of native creation.
    /// Words, kind and ceiling remain fixed throughout this request's lifetime.
    /// The ceiling is executor capacity, never admission by itself.
    pub fn for_pipeline(words: usize, kind: DriverKind, ceiling: usize, required: bool) -> Self {
        Self {
            estimate: CompilationPermit::driver_estimate(words),
            bounded: false,
            driver: Some(driver::Work {
                words,
                kind,
                ceiling,
                required,
            }),
            required_ticket: None,
            wait_generation: None,
            file_reclaimed: false,
            finished: false,
        }
    }

    pub fn live(words: usize, ceiling: usize, required: bool) -> Self {
        Self::for_pipeline(words, DriverKind::Unspecified, ceiling, required)
    }

    pub fn set_required(&mut self, required: bool) {
        if let Some(work) = &mut self.driver {
            work.required = required;
        }
        if !required {
            self.release_priority();
            self.wait_generation = None;
        }
    }

    fn update_priority(&mut self) -> io::Result<()> {
        if !self.finished
            && self.required_ticket.is_none()
            && let Some(work) = self.driver.filter(|work| work.required)
        {
            let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
            self.required_ticket = Some(state.drivers.register(work)?);
            changed(&mut state);
        }
        Ok(())
    }

    fn release_priority(&mut self) {
        if let Some(ticket) = self.required_ticket.take() {
            let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
            state.drivers.unregister(ticket);
            changed(&mut state);
        }
    }

    pub fn poll(&mut self, cancel: &AtomicBool) -> io::Result<DriverAdmission> {
        self.wait_generation = None;
        if self.finished || self.driver.is_some_and(|work| work.ceiling == 0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid or finished compilation admission request",
            ));
        }
        if let Err(error) = self.update_priority() {
            self.finished = true;
            self.release_priority();
            return Err(error);
        }
        let result = CompilationPermit::admit(
            self.estimate,
            false,
            self.bounded,
            false,
            cancel,
            &mut self.file_reclaimed,
            self.driver,
            self.required_ticket,
            &mut self.wait_generation,
        );
        self.finished = !matches!(&result, Ok(DriverAdmission::Waiting(_)));
        if self.finished {
            self.release_priority();
        }
        result
    }

    /// Wait only for attention after a failed poll, never for permission.
    /// The next poll rechecks all memory and cohort predicates. External
    /// headroom and cancellation retain the existing 100 ms observation bound.
    pub fn wait_for_change(&mut self, cancel: &AtomicBool) -> io::Result<()> {
        let Some(observed) = self.wait_generation.take() else {
            return Ok(());
        };
        let result: io::Result<()> = (|| {
            let state = STATE
                .lock()
                .map_err(|_| io::Error::other("compiler admission poisoned"))?;
            let (_state, _) = CHANGED
                .wait_timeout_while(state, Duration::from_millis(100), |state| {
                    state.generation == observed && !cancel.load(Ordering::Acquire)
                })
                .map_err(|_| io::Error::other("compiler admission poisoned"))?;
            Ok(())
        })();
        if result.is_err() {
            self.finished = true;
            self.release_priority();
        }
        result
    }
}

impl Drop for DriverAdmissionRequest {
    fn drop(&mut self) {
        self.finished = true;
        self.release_priority();
    }
}

/// Waiting owns no credits; a grant reserves the complete enforced CPU budget.
pub struct IsolatedAdmissionRequest(DriverAdmissionRequest);

impl IsolatedAdmissionRequest {
    pub fn new(estimate: u64) -> Self {
        Self(DriverAdmissionRequest {
            estimate,
            bounded: true,
            driver: None,
            required_ticket: None,
            wait_generation: None,
            file_reclaimed: false,
            finished: false,
        })
    }

    pub fn poll(&mut self, cancel: &AtomicBool) -> io::Result<DriverAdmission> {
        self.0.poll(cancel)
    }
}
