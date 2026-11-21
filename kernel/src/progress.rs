//! Exact continuations that can advance through the existing scheduler.
use crate::{CoreGate, Phase, ThreadId};
use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub(crate) struct ProgressQueue(BTreeSet<u64>);

impl ProgressQueue {
    pub(crate) fn is_empty(&self) -> bool { self.0.is_empty() }

    pub(crate) fn remove(&mut self, id: ThreadId) {
        self.0.remove(&id.raw());
    }

    pub(crate) fn batch(&self) -> Vec<ThreadId> {
        // IDs preserve the dense thread vector's creation order, including
        // after reaping. A batch cannot pull newly eligible work forward.
        self.0.iter().copied().map(ThreadId::from_raw).collect()
    }
}

impl crate::Kernel {
    pub(crate) fn refresh_progress(&mut self, id: ThreadId) {
        let ready = self.threads.get(id).is_some_and(|thread| {
            thread.phase == Phase::NeedsCore
                || (thread.phase == Phase::CoreWait
                    && (thread.current_core.is_some()
                        || self.cores.gate != Some(CoreGate::OneThreadPerCore)))
                || (thread.phase == Phase::Sleeping && thread.sleep_until <= self.now_ns)
        });
        if ready {
            self.progress.0.insert(id.raw());
        } else {
            self.progress.remove(id);
        }
    }
}
