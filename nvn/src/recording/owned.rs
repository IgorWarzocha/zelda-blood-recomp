//! Retain a complete flat submission before any CPU visibility wait.
use super::table::Recordings;
use crate::record::{CommandHandle, Error};
use std::sync::atomic::Ordering;

impl Recordings {
    pub(crate) fn owned_submission(
        &self,
        handles: &[CommandHandle],
    ) -> Result<super::Commands, Error> {
        let inner = self.lock();
        for handle in handles {
            if !inner.is_live(*handle) {
                return Err(Error::NotLive);
            }
        }
        // Published blocks reject Call/Jump; CallCommands is inlined by the
        // recording owner. Retain this exact version before releasing the lock.
        Ok(super::Commands::new(
            handles
                .iter()
                .map(|h| inner.slots[&h.value()].block.clone())
                .collect(),
        ))
    }
    /// Called only after CPU visibility waits and final deferred capture, in
    /// the same host runtime critical section as enqueue.
    pub(crate) fn issue_owned(&self) -> u64 {
        self.submits.fetch_add(1, Ordering::Relaxed) + 1
    }
}
