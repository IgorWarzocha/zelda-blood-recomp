//! Fiber calls must not execute the SDK's raw register-context swap as lifted
//! code. The native bridge must switch only after Rust callbacks have returned.

mod actions;
#[allow(unsafe_code)]
mod calls;
#[allow(unsafe_code)]
mod state;

pub(crate) use actions::{cancel_switch, take_switch};
pub(crate) use state::State;

use calls::{current, finalize, initialize, switch};
use host_cb::HostEntry;

use crate::{active, fault::BootFault};

pub(crate) const OVERRIDES: &[HostEntry] = &[
    HostEntry {
        name: kernel::SYM_INITIALIZE_FIBER,
        function: initialize,
    },
    HostEntry {
        name: kernel::SYM_FINALIZE_FIBER,
        function: finalize,
    },
    HostEntry {
        name: kernel::SYM_SWITCH_TO_FIBER,
        function: switch,
    },
    HostEntry {
        name: kernel::SYM_GET_CURRENT_FIBER,
        function: current,
    },
];

/// Natural fiber returns choose their next C continuation after the host
/// callback unwinds, just like an explicit SDK SwitchToFiber request.
pub(crate) fn returned(address: u64, next: u64) -> Result<(), BootFault> {
    let fibers = active::with_rest(|rest| rest.fibers.clone());
    let target = fibers
        .lock()
        .map_err(|_| state::fault("native fiber catalog poisoned"))?
        .returned(address, next)?;
    actions::queue(target)
}
