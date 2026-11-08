//! Procedures this port registers.
//!
//! The generated name list stays in the C tree. A name that is not one of
//! these returns no address, which is what the hardware does for an unknown
//! name. These four are the lookup the guest uses and the calls that reach
//! the renderer.

use super::address;
use super::finish;
use super::present;
use super::submit;

pub(crate) struct Proc {
    pub name: &'static str,
    pub host_name: &'static str,
    pub function: cpu::GuestFn,
}

pub(crate) static PROCS: &[Proc] = &[
    Proc {
        name: "nvnDeviceGetProcAddress",
        host_name: "nvn:nvnDeviceGetProcAddress",
        function: address::guest,
    },
    Proc {
        name: "nvnQueueSubmitCommands",
        host_name: "nvn:nvnQueueSubmitCommands",
        function: submit::guest,
    },
    Proc {
        name: "nvnQueuePresentTexture",
        host_name: "nvn:nvnQueuePresentTexture",
        function: present::guest,
    },
    Proc {
        name: "nvnQueueFinish",
        host_name: "nvn:nvnQueueFinish",
        function: finish::guest,
    },
];
