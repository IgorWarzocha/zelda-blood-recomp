//! Virtual cores.
//!
//! A guest thread holds one core while it runs guest code and releases it on a
//! wait, sleep, yield, exit, or blocking host call. A waiter with a better
//! priority asks the owner to release at its next SVC or indirect call.
//! `TOTK_FREE_CORES` leaves the one-thread-per-core gate off.

use crate::id::{AffinityMask, CORE_COUNT, CoreId, ThreadId};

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
#[derive(Debug)]
pub struct VirtualCores {
    pub owners: [Option<ThreadId>; CORE_COUNT],
    /// Core-wait order (`cseq`).
    pub(crate) wait: Vec<ThreadId>,
    eligible: [Vec<ThreadId>; CORE_COUNT],
    pub(crate) waiting_mask: std::sync::Arc<std::sync::atomic::AtomicU64>,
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
            eligible: Default::default(),
            waiting_mask: Default::default(),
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

    pub(crate) fn assign(&mut self, core: CoreId, thread: ThreadId) {
        self.owners[core.index() as usize] = Some(thread);
        let held = self.owners.iter().filter(|owner| owner.is_some()).count() as u32;
        if held > self.held_max {
            self.held_max = held;
        }
    }

    pub(crate) fn clear(&mut self, core: CoreId) {
        self.owners[core.index() as usize] = None;
    }

    /// Free core: the ideal core when it is allowed and idle, else the lowest idle allowed core.
    pub(crate) fn find_free(&self, ideal: i32, affinity: AffinityMask) -> Option<CoreId> {
        if (0..CORE_COUNT as i32).contains(&ideal) {
            let core = CoreId::new(ideal as u8).unwrap();
            if affinity.allows(core) && self.owners[core.index() as usize].is_none() {
                return Some(core);
            }
        }
        (0..CORE_COUNT).find_map(|index| {
            let core = CoreId::new(index as u8).unwrap();
            (affinity.allows(core) && self.owners[index].is_none()).then_some(core)
        })
    }

    pub(crate) fn eligible(&self, core: CoreId) -> &[ThreadId] {
        &self.eligible[core.index() as usize]
    }

    pub(crate) fn enqueue(&mut self, thread: ThreadId, mask: AffinityMask) {
        self.waiting_mask.fetch_or(mask.bits(), std::sync::atomic::Ordering::Release);
        self.wait.insert(0, thread);
        for (i, row) in self.eligible.iter_mut().enumerate() {
            if mask.bits() & (1 << i) != 0 {
                row.insert(0, thread);
            }
        }
    }

    // An affinity change does not re-enqueue a waiter or change its core_seq.
    pub(crate) fn reindex(&mut self, thread: ThreadId, old: AffinityMask, new: AffinityMask) {
        if old == new || !self.wait.contains(&thread) {
            return;
        }
        for (i, row) in self.eligible.iter_mut().enumerate() {
            let bit = 1 << i;
            if (old.bits() ^ new.bits()) & bit == 0 {
                continue;
            }
            if new.bits() & bit == 0 {
                row.retain(|id| *id != thread);
            } else {
                let at = self.wait.iter().take_while(|id| **id != thread)
                    .filter(|id| row.contains(id)).count();
                row.insert(at, thread);
            }
        }
        self.publish_waiters();
    }

    pub(crate) fn dequeue(&mut self, thread: ThreadId) {
        if let Some(at) = self.wait.iter().position(|id| *id == thread) {
            self.wait.remove(at);
            for row in &mut self.eligible {
                row.retain(|id| *id != thread);
            }
            self.publish_waiters();
        }
    }

    fn publish_waiters(&self) {
        let mask = self.eligible.iter().enumerate().fold(0, |bits, (i, row)| {
            bits | (u64::from(!row.is_empty()) << i)
        });
        self.waiting_mask.store(mask, std::sync::atomic::Ordering::Release);
    }
}

impl Default for VirtualCores {
    fn default() -> Self {
        Self::new()
    }
}
