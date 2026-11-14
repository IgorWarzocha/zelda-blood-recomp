//! Scheduler phase of one guest thread.
//!
//! `settle` resumes recorded [`Phase::NeedsCore`] and eligible [`Phase::CoreWait`]
//! threads. Core waiters need an assigned core unless the core gate is disabled.
//! A thread inside `block` is [`Phase::Blocked`] and does not hold a core.

use crate::svc::{Registers, SvcHandled};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Created,
    Running,
    NeedsCore,
    CoreWait,
    Blocked,
    Sleeping,
    HostAway,
    Exited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Finish {
    pub x0: Option<u64>,
    pub x1: Option<u64>,
    pub x2: Option<u64>,
}

impl Finish {
    pub(crate) const fn empty() -> Self {
        Self {
            x0: None,
            x1: None,
            x2: None,
        }
    }

    pub(crate) const fn x0(value: u64) -> Self {
        Self {
            x0: Some(value),
            x1: None,
            x2: None,
        }
    }
}

/// What to do once the thread is running on a core again.
#[derive(Clone, Debug)]
pub(crate) enum After {
    None,
    Finish(Finish),
    /// `WaitSynchronization` woke with this `block` result.
    Sync(u32),
    Deferred {
        imm: u32,
        regs: Registers,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct SyncWait {
    pub handles: Vec<u32>,
    pub timeout: i64,
    pub start: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FiberRegs {
    pub sp: u64,
    pub tpidr: u64,
    pub tpidrro: u64,
    pub fpcr: u64,
    pub fpsr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ready {
    pub handled: SvcHandled,
    pub regs: Registers,
}
