//! Bounded supervisor facts. Running children are not optimizer telemetry.
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, Default)]
pub(in crate::native::replay) struct Snapshot {
    pub total: usize,
    pub queued: usize,
    pub checking: usize,
    pub credit_wait: usize,
    pub admitted: usize,
    pub starting: usize,
    pub running: usize,
    pub validating: usize,
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub last_completion: Option<Instant>,
}
pub(in crate::native::replay) struct Jobs(Mutex<Snapshot>, Mutex<Option<String>>);
impl Jobs {
    pub fn new(total: usize) -> Arc<Self> {
        Arc::new(Self(
            Mutex::new(Snapshot {
                total,
                queued: total,
                ..Default::default()
            }),
            Mutex::new(None),
        ))
    }
    pub fn failure(&self) -> Option<String> {
        self.1.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn fail(&self, cause: String) {
        self.1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(cause);
    }
    pub fn snapshot(&self) -> Snapshot {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn cancel_queued(&self) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.cancelled += s.queued;
        s.queued = 0;
    }
    pub fn begin(self: &Arc<Self>) -> Job {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.queued -= 1;
        s.checking += 1;
        Job {
            jobs: self.clone(),
            stage: Stage::Checking,
            terminal: false,
        }
    }
}
#[derive(Clone, Copy)]
pub(in crate::native::replay) enum Stage {
    Checking,
    CreditWait,
    Admitted,
    Running,
    Validating,
}
impl Stage {
    fn count(self, s: &mut Snapshot) -> &mut usize {
        match self {
            Self::Checking => &mut s.checking,
            Self::CreditWait => &mut s.credit_wait,
            Self::Admitted => &mut s.starting,
            Self::Running => &mut s.running,
            Self::Validating => &mut s.validating,
        }
    }
}
pub(in crate::native::replay) struct Job {
    jobs: Arc<Jobs>,
    stage: Stage,
    terminal: bool,
}
impl Job {
    fn stage(&mut self, next: Stage) {
        let mut s = self.jobs.0.lock().unwrap_or_else(|e| e.into_inner());
        *self.stage.count(&mut s) -= 1;
        *next.count(&mut s) += 1;
        self.stage = next;
    }
    pub fn finish(mut self, success: bool, cancelled: bool) {
        let mut s = self.jobs.0.lock().unwrap_or_else(|e| e.into_inner());
        *self.stage.count(&mut s) -= 1;
        if success {
            s.completed += 1;
            s.last_completion = Some(Instant::now());
        } else if cancelled {
            s.cancelled += 1;
        } else {
            s.failed += 1;
        }
        self.terminal = true;
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if !self.terminal {
            let mut s = self.jobs.0.lock().unwrap_or_else(|e| e.into_inner());
            *self.stage.count(&mut s) -= 1;
            s.failed += 1;
        }
    }
}
thread_local! { static CURRENT: std::cell::RefCell<Option<Job>> = const { std::cell::RefCell::new(None) }; }
pub(in crate::native::replay) fn supervise<T>(
    jobs: &Arc<Jobs>,
    cancel: &std::sync::atomic::AtomicBool,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            CURRENT.with(|slot| {
                slot.borrow_mut().take();
            });
        }
    }
    CURRENT.with(|slot| {
        assert!(slot.borrow().is_none());
        *slot.borrow_mut() = Some(jobs.begin());
    });
    let _clear = Clear;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let result = match result {
        Ok(result) => result,
        Err(panic) => {
            let detail = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("non-string panic");
            Err(format!("native artifact worker panicked: {detail}"))
        }
    };
    let was_cancelled = cancel.load(std::sync::atomic::Ordering::Acquire);
    if let Err(cause) = &result {
        if !was_cancelled {
            jobs.fail(cause.clone());
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
    }
    CURRENT.with(|slot| {
        slot.borrow_mut()
            .take()
            .unwrap()
            .finish(result.is_ok(), was_cancelled)
    });
    result
}
pub(in crate::native::replay) fn stage(next: Stage) {
    CURRENT.with(|slot| {
        if let Some(job) = slot.borrow_mut().as_mut() {
            job.stage(next);
        }
    });
}
pub(in crate::native::replay) fn admitted() {
    CURRENT.with(|slot| {
        if let Some(job) = slot.borrow_mut().as_mut() {
            job.stage(Stage::Admitted);
            job.jobs
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .admitted += 1;
        }
    });
}
