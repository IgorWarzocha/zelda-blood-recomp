//! Only the actual read-proof owner participates in these short acquisitions.
use super::*;
use std::sync::{Mutex, MutexGuard, TryLockError};

pub(super) fn lock<'a, T>(
    owner: &'a Mutex<T>,
    role: &'static str,
) -> Result<MutexGuard<'a, T>, BootFault> {
    if !platform::frame_trace::event_enabled("nvn_preparation_owner_wait") {
        return owner
            .lock()
            .map_err(|_| fault(("NVN read owner poisoned", role)));
    }
    match owner.try_lock() {
        Ok(owner) => Ok(owner),
        Err(TryLockError::Poisoned(_)) => Err(fault(("NVN read owner poisoned", role))),
        Err(TryLockError::WouldBlock) => {
            let _span = platform::frame_trace::Span::begin(
                "nvn_preparation_owner_wait",
                format_args!("role={role}"),
            );
            owner
                .lock()
                .map_err(|_| fault(("NVN read owner poisoned", role)))
        }
    }
}
