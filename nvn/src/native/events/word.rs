use super::super::{Error, Runtime};
use crate::native::DeviceSession;
use crate::record::EventSignalMode;

pub(in crate::native) struct Snapshot {
    pub value: u32,
    pub cpu_epoch: u64,
    pub gpu_epoch: Option<crate::native::ReplayEpoch>,
}

impl Runtime {
    pub(in crate::native) fn event_read(&self, address: u64) -> Result<u32, Error> {
        Ok(self.event_snapshot(address)?.value)
    }
}
impl DeviceSession {
    pub(in crate::native) fn event_producer_done(
        &self,
        snapshot: &Snapshot,
    ) -> Result<bool, Error> {
        match snapshot.gpu_epoch {
            Some(epoch) => self.canonical_epoch_done(epoch),
            None => Ok(true),
        }
    }

    pub(in crate::native) fn event_wait_ready(
        &self,
        wait: &crate::record::WaitEvent,
    ) -> Result<bool, Error> {
        let spans = self.gpu_cpu_word_spans(wait.storage.value(), 4)?;
        if self.pending_counter_epoch(&spans)?.is_some() {
            return Ok(false);
        }
        // Readiness is only a scheduling hint. Replay still checks exact
        // canonical byte producers before consuming this atomic observation.
        let snapshot = self.canonical_event_snapshot(wait.storage.value())?;
        Ok(wait.satisfied(snapshot.value) && self.event_producer_done(&snapshot)?)
    }

    pub(in crate::native) fn event_release(
        &self,
        signal: &crate::record::SignalEvent,
        epoch: crate::native::ReplayEpoch,
    ) -> Result<(), Error> {
        self.ensure_replay_healthy()?;
        self.signal_event_word(
            signal.storage.value(),
            signal.mode,
            signal.value,
            Some(epoch),
        )?;
        super::super::replay::phase_profile::observe_signal(
            *signal,
            epoch,
            self.phase.source_ticket(),
        );
        platform::frame_trace::event(
            "event_release",
            format_args!(
                "ticket={:?} epoch={} address={} mode={:?} value={}",
                self.phase.source_ticket(),
                epoch.0,
                signal.storage.value(),
                signal.mode,
                signal.value
            ),
        );
        Ok(())
    }
}
impl Runtime {
    pub(in crate::native) fn event_read_atomic(&self, address: u64) -> Result<u32, Error> {
        self.shared
            .memory
            .lock()
            .map_err(|_| Error::Memory { address, size: 4 })?
            .atomic_load_u32(::memory::GuestAddr::new(address))
            .map_err(|_| Error::Memory { address, size: 4 })
    }
}
impl DeviceSession {
    /// GPU replay calls this only after its preceding hardware work completes.
    /// CPU signals use the same atomic word as native guest memory operations.
    pub(in crate::native) fn event_write_atomic(
        &self,
        address: u64,
        mode: EventSignalMode,
        value: u32,
    ) -> Result<(), Error> {
        let mut space = self
            .shared
            .memory
            .lock()
            .map_err(|_| Error::Memory { address, size: 4 })?;
        let address = ::memory::GuestAddr::new(address);
        match mode {
            EventSignalMode::Write => space.atomic_store_u32(address, value),
            EventSignalMode::Add => space.atomic_add_u32(address, value).map(|_| ()),
        }
        .map_err(|_| Error::Memory {
            address: address.get(),
            size: 4,
        })
    }
}
