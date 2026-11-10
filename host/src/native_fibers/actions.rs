//! Requests survive only until the current Rust host callback returns to C.

use std::cell::RefCell;

use compiled_guest::FiberTarget;

use super::state::fault;
use crate::fault::BootFault;

thread_local! {
    static SWITCH: RefCell<Option<FiberTarget>> = const { RefCell::new(None) };
}

pub(crate) fn take_switch() -> Option<FiberTarget> {
    SWITCH.with(|slot| slot.borrow_mut().take())
}

pub(crate) fn cancel_switch() {
    // Dropping an unconsumed destination releases its C-side reservation.
    drop(take_switch());
}

pub(super) fn queue(target: FiberTarget) -> Result<(), BootFault> {
    SWITCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return Err(fault("a native fiber switch is already queued"));
        }
        *slot = Some(target);
        Ok(())
    })
}
