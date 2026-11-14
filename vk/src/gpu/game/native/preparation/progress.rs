//! Host compilation lifecycle, independent of GPU completion and installation.
use std::sync::Mutex;
use std::time::Instant;

#[derive(Clone, Copy, Default, Debug)]
pub struct NativePreparationProgress {
    pub queued: usize,
    pub credit_wait: usize,
    pub admitted: usize,
    pub running: usize,
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub last_completion: Option<Instant>,
}
#[derive(Default)]
pub(super) struct Progress(Mutex<NativePreparationProgress>);
impl Progress {
    pub fn snapshot(&self) -> NativePreparationProgress {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn enqueue(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).queued += 1;
    }
    pub fn cancel(&self, queued: usize) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.queued -= queued;
        s.cancelled += queued;
    }
    pub fn begin(&self) -> Attempt<'_> {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.queued -= 1;
        s.credit_wait += 1;
        Attempt {
            progress: self,
            running: false,
            finished: false,
        }
    }
}
pub(super) struct Attempt<'a> {
    progress: &'a Progress,
    running: bool,
    finished: bool,
}
impl Attempt<'_> {
    pub fn admitted(&mut self) {
        let mut s = self.progress.0.lock().unwrap_or_else(|e| e.into_inner());
        s.credit_wait -= 1;
        s.running += 1;
        s.admitted += 1;
        self.running = true;
    }
    pub fn finish(mut self, success: bool, cancelled: bool) {
        let mut s = self.progress.0.lock().unwrap_or_else(|e| e.into_inner());
        if self.running {
            s.running -= 1;
        } else {
            s.credit_wait -= 1;
        }
        if success {
            s.completed += 1;
            s.last_completion = Some(Instant::now());
        } else if cancelled {
            s.cancelled += 1;
        } else {
            s.failed += 1;
        }
        self.finished = true;
    }
}
impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut s = self.progress.0.lock().unwrap_or_else(|e| e.into_inner());
            if self.running {
                s.running -= 1;
            } else {
                s.credit_wait -= 1;
            }
            s.failed += 1;
        }
    }
}
