//! Retain a complete flat submission before any CPU visibility wait.
use super::table::Recordings;
use crate::record::{CommandHandle, Error};

impl Recordings {
    pub(crate) fn owned_submission(
        &self,
        handles: &[CommandHandle],
    ) -> Result<super::Commands, Error> {
        let inner = self.lock();
        for handle in handles {
            if !inner.slots.contains_key(&handle.value()) {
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
}
