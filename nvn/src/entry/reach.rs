//! Make one guest ticket visible on the renderer.
//!
//! Pump records the ready prefix. `complete_to` advances the physical fence
//! the ticket waits on. A ticket of zero is already done.

use vk::GuestTicket;

use super::error::Error;

pub(crate) fn reach(backend: &mut vk::Backend, ticket: u64) -> Result<(), Error> {
    let ticket = GuestTicket::new(ticket);
    if backend.fence_wait(ticket) {
        return Ok(());
    }
    backend.pump().map_err(Error::Renderer)?;
    if let Some(physical) = backend.physical_of(ticket) {
        if physical > 0 {
            backend.complete_to(physical);
        }
    }
    if backend.fence_wait(ticket) {
        Ok(())
    } else {
        Err(Error::Stalled)
    }
}
