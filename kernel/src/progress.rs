//! Threads `settle` must visit, recorded at the transition that made them runnable.
//!
//! A full thread walk is not repeated on clock ticks that wake nobody.

use crate::ThreadId;
use crate::core::CoreGate;
use crate::phase::Phase;
use crate::thread::GuestThread;

pub(crate) fn runnable(thread: &GuestThread, gate: Option<CoreGate>) -> bool {
    match thread.phase {
        Phase::NeedsCore => true,
        Phase::CoreWait => {
            thread.current_core.is_some() || gate != Some(CoreGate::OneThreadPerCore)
        }
        _ => false,
    }
}

impl crate::Kernel {
    pub(crate) fn note_progress(&mut self, id: ThreadId) {
        let gate = self.cores.gate;
        let queued = {
            let Some(thread) = self.threads.get_mut(id) else {
                return;
            };
            if thread.progress_queued || !runnable(thread, gate) {
                false
            } else {
                thread.progress_queued = true;
                true
            }
        };
        if queued {
            self.progress.push(id);
        }
    }
}
