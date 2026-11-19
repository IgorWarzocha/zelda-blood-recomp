//! A committed event can make a parked queue worth returning the renderer for.
//! Attention grants no event value, acquire, byte visibility or completion proof.
use super::*;
use crate::native::DeviceSession;
use crate::record::{EventSignalMode, SignalEvent, WaitEvent};
use std::sync::atomic::Ordering;

impl DeviceSession {
    pub(in crate::native) fn event_attention_generation(&self) -> u64 {
        self.shared
            .sync
            .writers
            .event_attention
            .load(Ordering::Acquire)
    }

    pub(in crate::native::asynchronous) fn set_replay_event_wait(
        &self,
        queue: u64,
        wait: Option<WaitEvent>,
    ) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if let Some(wait) = wait {
            writers.parked_event_waits.insert(queue, wait);
        } else {
            writers.parked_event_waits.remove(&queue);
        }
        Ok(())
    }
}
impl Runtime {
    pub(in crate::native::asynchronous) fn committed_event_attention(
        &self,
        events: &[SignalEvent],
    ) -> Result<(), Error> {
        if events.is_empty() {
            return Ok(());
        }
        let coordinator = &self.shared.sync.writers;
        let writers = coordinator.lock()?;
        writers.healthy()?;
        let matched = writers.parked_event_waits.values().any(|wait| {
            // Only the last write to this word describes the committed value.
            // Add requires its actual atomic result, never the input delta.
            events
                .iter()
                .rev()
                .find(|signal| signal.storage == wait.storage)
                .is_some_and(|signal| {
                    signal.mode == EventSignalMode::Write && wait.satisfied(signal.value)
                })
        });
        if matched {
            coordinator.event_attention.fetch_add(1, Ordering::Release);
        }
        Ok(())
    }

    pub(in crate::native::asynchronous) fn discard_event_waits(&self, queue: Option<u64>) {
        // Teardown discards scheduling hints only. Poison remains observable
        // through ordinary admission and the shared failure latch.
        if let Ok(mut writers) = self.shared.sync.writers.state.lock() {
            if let Some(queue) = queue {
                writers.parked_event_waits.remove(&queue);
            } else {
                writers.parked_event_waits.clear();
            }
        }
    }
}
