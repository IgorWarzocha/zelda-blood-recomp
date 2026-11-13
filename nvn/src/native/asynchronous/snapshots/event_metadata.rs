//! Existing packet/release generations only; never observe or renew guest bytes.
use super::*;

impl Runtime {
    pub(in crate::native::asynchronous) fn event_diagnostic_epochs(
        &self,
        address: u64,
        packet: &Packet,
    ) -> Result<(u64, u64, u64, Option<ReplayEpoch>), Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok((
            packet.epoch,
            packet.cpu_epoch,
            visibility.events.get(&address).copied().unwrap_or(0),
            visibility.gpu_events.get(&address).copied(),
        ))
    }
}
