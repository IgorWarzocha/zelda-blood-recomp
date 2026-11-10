//! Event objects retain a guest storage address, never a synthetic completion.

mod api;
pub(in crate::native) mod word;

use super::{Error, Runtime, memory::u64_at};

impl Runtime {
    pub(super) fn event_storage(&self, event: u64) -> Result<u64, Error> {
        let bytes = self.read(event, 16)?;
        if &bytes[..4] != b"EVNT" {
            return Err(Error::Object(event));
        }
        let address = u64_at(&bytes, 8);
        if address == 0 || address & 3 != 0 {
            return Err(Error::Argument);
        }
        Ok(address)
    }
}
