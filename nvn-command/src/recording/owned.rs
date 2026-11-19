//! Retain a complete flat submission before any CPU visibility wait.
use super::table::Recordings;
use crate::record::{CommandHandle, Error};

impl Recordings {
    pub fn owned_submission(&self, handles: &[CommandHandle]) -> Result<super::Commands, Error> {
        let inner = self.lock();
        for handle in handles {
            if !inner.slots.contains_key(&handle.value()) {
                return Err(Error::NotLive);
            }
        }
        // Snapshot the exact linked pages while all handles are still live.
        Ok(super::Commands::new(
            handles
                .iter()
                .flat_map(|h| inner.slots[&h.value()].pages.iter().cloned())
                .collect(),
        ))
    }
}
