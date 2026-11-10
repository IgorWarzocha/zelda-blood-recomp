use super::{Error, Runtime};
use crate::record::{Body, EventSignalMode, EventWaitMode, GuestAddr, SignalEvent, WaitEvent};

impl Runtime {
    pub(super) fn event_record(&self, name: &str, x: &[u64; 32]) -> Result<Option<Body>, Error> {
        Ok(Some(match name {
            "nvnCommandBufferSignalEvent" => Body::SignalEvent(SignalEvent {
                storage: GuestAddr::new(self.event_storage(x[1])?),
                mode: match x[2] {
                    0 => EventSignalMode::Write,
                    1 => EventSignalMode::Add,
                    _ => return Err(Error::Argument),
                },
                value: x[5] as u32,
            }),
            "nvnCommandBufferWaitEvent" => Body::WaitEvent(WaitEvent {
                storage: GuestAddr::new(self.event_storage(x[1])?),
                mode: match x[2] {
                    0 => EventWaitMode::Equal,
                    1 => EventWaitMode::GequalWrap,
                    _ => return Err(Error::Argument),
                },
                value: x[3] as u32,
            }),
            _ => return Ok(None),
        }))
    }
}
