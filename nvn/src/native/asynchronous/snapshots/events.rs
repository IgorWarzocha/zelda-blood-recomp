//! Event word ownership and atomic CPU/GPU source provenance.
use super::*;
use crate::native::DeviceSession;

impl Runtime {
    pub(in crate::native) fn attach_event(&self, address: u64, attach: bool) -> Result<(), Error> {
        let mut v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        if attach {
            let count = v.owners.entry(address).or_default();
            *count = count.checked_add(1).ok_or(Error::Argument)?;
        } else if let Some(count) = v.owners.get_mut(&address) {
            *count -= 1;
            if *count == 0 {
                v.owners.remove(&address);
                v.events.remove(&address);
                v.gpu_events.remove(&address);
            }
        }
        Ok(())
    }
}
impl DeviceSession {
    pub(in crate::native) fn signal_event_word(
        &self,
        address: u64,
        mode: crate::record::EventSignalMode,
        value: u32,
        producer: Option<ReplayEpoch>,
    ) -> Result<(), Error> {
        if producer.is_none() {
            self.publish_cpu_sources();
        }
        let aliases = if producer.is_some() {
            self.gpu_cpu_word_spans(address, 4)?
        } else {
            Vec::new()
        };
        let mut v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let cpu_epoch = if producer.is_none() {
            v.cpu_epoch.checked_add(1).ok_or(Error::Argument)?
        } else {
            v.cpu_epoch
        };
        if producer.is_some() {
            v.written(
                &aliases,
                self.phase.source_ticket(),
                "completed-gpu-event-word",
            )?;
        }
        // Source invalidation, provenance, and the release word share this
        // lock. No observer can pair a new source version with the old word.
        self.event_write_atomic(address, mode, value)?;
        if let Some(epoch) = producer {
            v.gpu_events.insert(address, epoch);
        } else {
            v.cpu_epoch = cpu_epoch;
            v.events.insert(address, cpu_epoch);
            v.gpu_events.remove(&address);
        }
        Ok(())
    }
}
impl Runtime {
    pub(in crate::native) fn event_snapshot(
        &self,
        address: u64,
    ) -> Result<crate::native::events::word::Snapshot, Error> {
        self.snapshot_event_word(address, || self.event_read_atomic(address))
    }
}
impl DeviceSession {
    pub(in crate::native) fn canonical_event_snapshot(
        &self,
        address: u64,
    ) -> Result<crate::native::events::word::Snapshot, Error> {
        self.snapshot_event_word(address, || {
            self.shared
                .memory
                .lock()
                .map_err(|_| Error::Memory { address, size: 4 })?
                .canonical_atomic_load_u32(::memory::GuestAddr::new(address))
                .map_err(|_| Error::Memory { address, size: 4 })
        })
    }

    fn snapshot_event_word(
        &self,
        address: u64,
        read: impl FnOnce() -> Result<u32, Error>,
    ) -> Result<crate::native::events::word::Snapshot, Error> {
        let v = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(crate::native::events::word::Snapshot {
            value: read()?,
            cpu_epoch: v.events.get(&address).copied().unwrap_or(0),
            gpu_epoch: v.gpu_events.get(&address).copied(),
        })
    }
}
