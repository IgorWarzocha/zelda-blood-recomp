//! Virtual cores.
//!
//! A guest thread holds one core while it runs guest code and releases it on a
//! wait, sleep, yield, exit, or blocking host call. A waiter with a better
//! priority asks the owner to release at its next SVC or indirect call.
//! `TOTK_FREE_CORES` leaves the one-thread-per-core gate off.

use crate::id::{CoreId, KernelError, ThreadId, CORE_COUNT};

/// How long a waiter spins before the first asynchronous interrupt.
pub const PREEMPT_FIRST_WAIT_NS: u64 = 250_000;
/// Minimum gap between interrupts of the same owner.
pub const PREEMPT_RETRY_GAP_NS: u64 = 1_000_000;

/// `TOTK_ASYNC_PREEMPT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreemptMode {
    /// `0`: raw priority, no interrupt, no preemption-disable count.
    Off,
    /// On: priority inheritance, preemption disable, and owner interruption.
    Interrupt,
    /// `2`: inheritance and preemption disable, without interrupting owners.
    InheritOnly,
}

/// `TOTK_FREE_CORES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreGate {
    OneThreadPerCore,
    Ungated,
}

/// `SetThreadCoreMask` arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdealCoreArg {
    /// Non-negative ideal core, stored as given.
    Index(u32),
    /// `-1`. The kernel stores core 0.
    ProcessDefault,
    /// Any other negative. The ideal core stays unchanged.
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreMaskUpdate {
    pub ideal: IdealCoreArg,
    /// Guest affinity. Zero keeps the current mask.
    pub affinity: u64,
}

impl CoreMaskUpdate {
    pub const fn from_guest(ideal: i32, affinity: u64) -> Self {
        let ideal = if ideal >= 0 {
            IdealCoreArg::Index(ideal as u32)
        } else if ideal == -1 {
            IdealCoreArg::ProcessDefault
        } else {
            IdealCoreArg::Keep
        };
        Self { ideal, affinity }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreStats {
    pub held_now: usize,
    pub held_max: u32,
}

/// Owners of cores 0–5, plus threads waiting for a core.
#[derive(Clone, Debug)]
pub struct VirtualCores {
    pub owners: [Option<ThreadId>; CORE_COUNT],
    /// Core-wait order (`cseq`).
    pub wait: Vec<ThreadId>,
    pub held_max: u32,
    /// `None` until `TOTK_FREE_CORES` is resolved.
    pub gate: Option<CoreGate>,
    /// `None` until `TOTK_ASYNC_PREEMPT` is resolved.
    pub preempt: Option<PreemptMode>,
}

impl VirtualCores {
    pub fn new() -> Self {
        Self {
            owners: [None; CORE_COUNT],
            wait: Vec::new(),
            held_max: 0,
            gate: None,
            preempt: None,
        }
    }

    pub fn stats(&self) -> CoreStats {
        CoreStats {
            held_now: self.owners.iter().filter(|owner| owner.is_some()).count(),
            held_max: self.held_max,
        }
    }

    pub fn release(&mut self, thread: ThreadId) -> Result<(), KernelError> {
        let _ = thread;
        Err(KernelError::Unimplemented)
    }

    pub fn acquire(&mut self, thread: ThreadId) -> Result<CoreId, KernelError> {
        let _ = thread;
        Err(KernelError::Unimplemented)
    }

    /// Preemption point at each SVC and indirect guest call.
    pub fn checkpoint(&mut self, thread: ThreadId) -> Result<(), KernelError> {
        let _ = thread;
        Err(KernelError::Unimplemented)
    }

    pub fn apply_mask(
        &mut self,
        thread: ThreadId,
        update: CoreMaskUpdate,
    ) -> Result<(), KernelError> {
        let _ = (thread, update);
        Err(KernelError::Unimplemented)
    }
}

impl Default for VirtualCores {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_update_keeps_negative_ideals_other_than_default() {
        assert_eq!(CoreMaskUpdate::from_guest(-2, 0).ideal, IdealCoreArg::Keep);
        assert_eq!(
            CoreMaskUpdate::from_guest(-1, 1).ideal,
            IdealCoreArg::ProcessDefault
        );
        assert_eq!(
            CoreMaskUpdate::from_guest(5, 0x3f).ideal,
            IdealCoreArg::Index(5)
        );
    }

    #[test]
    fn empty_cores_report_nobody_held() {
        let cores = VirtualCores::new();
        assert_eq!(cores.stats().held_now, 0);
        assert_eq!(cores.stats().held_max, 0);
        assert!(cores.gate.is_none());
    }
}
