//! Logical admission lifetimes, including priority and one file-reclaim probe.
use super::*;

#[derive(Debug)]
pub struct DriverAdmissionRequest {
    estimate: u64,
    bounded: bool,
    live: Option<driver::Work>,
    priority_registered: bool,
    file_reclaimed: bool,
    finished: bool,
}

impl DriverAdmissionRequest {
    pub fn new(words: usize) -> Self {
        Self {
            estimate: CompilationPermit::driver_estimate(words),
            bounded: false,
            live: None,
            priority_registered: false,
            file_reclaimed: false,
            finished: false,
        }
    }

    pub fn live(words: usize, ceiling: usize, required: bool) -> Self {
        let mut request = Self::new(words);
        request.live = Some(driver::Work {
            words,
            ceiling,
            required,
        });
        request
    }

    pub fn set_required(&mut self, required: bool) {
        if let Some(work) = &mut self.live {
            work.required = required;
        }
    }

    fn update_priority(&mut self) {
        let register = !self.finished && self.live.is_some_and(|work| work.required);
        if register != self.priority_registered {
            let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
            state.drivers.waiting(register);
            self.priority_registered = register;
            CHANGED.notify_all();
        }
    }

    pub fn poll(&mut self, cancel: &AtomicBool) -> io::Result<DriverAdmission> {
        if self.finished || self.live.is_some_and(|work| work.ceiling == 0) {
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
            self.live,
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
        let mut request = DriverAdmissionRequest::new(0);
        request.estimate = estimate;
        request.bounded = true;
        Self(request)
    }

    pub fn poll(&mut self, cancel: &AtomicBool) -> io::Result<DriverAdmission> {
        self.0.poll(cancel)
    }
}
