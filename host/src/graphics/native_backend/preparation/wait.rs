//! Measure only actual device-owner contention during detached preparation.
use super::*;

pub(in crate::graphics) fn lock_preparation_device<'a>(
    owner: &'a SharedDevice,
    role: &'static str,
) -> Result<std::sync::MutexGuard<'a, GuestDevice>, BootFault> {
    if !platform::frame_trace::event_enabled("nvn_preparation_owner_wait") {
        return lock_device(owner);
    }
    match owner.gpu.try_lock() {
        Ok(guest) => Ok(guest),
        Err(TryLockError::Poisoned(_)) => Err(BootFault::Poisoned {
            what: "native NVN device",
        }),
        Err(TryLockError::WouldBlock) => {
            let _wait = platform::frame_trace::Span::begin(
                "nvn_preparation_owner_wait",
                format_args!("role={role}"),
            );
            lock_device(owner)
        }
    }
}
