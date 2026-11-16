//! Logical admission lifetimes, including priority and one file-reclaim probe.
use super::*;

#[derive(Debug)]
pub struct DriverAdmissionRequest {
    estimate: u64,
    bounded: bool,
    driver: Option<driver::Work>,
    priority_registered: bool,
    file_reclaimed: bool,
    finished: bool,
}

impl DriverAdmissionRequest {
    pub fn new(words: usize) -> Self {
        Self::for_pipeline(words, DriverKind::Unspecified, 1, true)
    }

    /// Scheduling phase does not change the heap expansion of native creation.
    /// `ceiling` is the real executor capacity, never admission by itself.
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
            priority_registered: false,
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
    }

    fn update_priority(&mut self) {
        let register = !self.finished && self.driver.is_some_and(|work| work.required);
        if register != self.priority_registered {
            let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
            state.drivers.waiting(register);
            self.priority_registered = register;
            CHANGED.notify_all();
        }
    }

    pub fn poll(&mut self, cancel: &AtomicBool) -> io::Result<DriverAdmission> {
        if self.finished || self.driver.is_some_and(|work| work.ceiling == 0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid or finished compilation admission request",
            ));
        }
        self.update_priority();
        let result = CompilationPermit::admit(
            self.estimate,
            false,
            self.bounded,
            false,
            cancel,
            &mut self.file_reclaimed,
            self.driver,
        );
        self.finished = !matches!(&result, Ok(DriverAdmission::Waiting(_)));
        self.update_priority();
        result
    }
}

impl Drop for DriverAdmissionRequest {
    fn drop(&mut self) {
        self.finished = true;
        self.update_priority();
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
            priority_registered: false,
            file_reclaimed: false,
            finished: false,
        })
    }

    pub fn poll(&mut self, cancel: &AtomicBool) -> io::Result<DriverAdmission> {
        self.0.poll(cancel)
    }
}
