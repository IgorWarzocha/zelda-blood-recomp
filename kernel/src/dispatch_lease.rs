//! A worker can renew an island grant against the scheduler drive already
//! performed by a peer. Core ownership alone is not a timer or progress proof.
use crate::{CoreGate, Kernel, Phase, PreemptMode, ThreadId};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU64, Ordering},
};

#[derive(Clone, Debug)]
pub struct DispatchLease {
    owner: Arc<AtomicU8>,
    horizon: Arc<AtomicU64>,
    waiting: Arc<AtomicU64>,
}

impl DispatchLease {
    pub fn remaining(&self, now: u64) -> u64 {
        let end = self.horizon.load(Ordering::Acquire);
        if self.owner.load(Ordering::Acquire) != 0 {
            end.saturating_sub(now)
        } else {
            0
        }
    }

    /// Only services fully answered by this scheduler view. A nonempty
    /// waiter row returns to the kernel for the real priority decision.
    pub fn service(&self, imm: u32, x0: u64, now: u64) -> Option<(u64, u64)> {
        let remaining = self.horizon.load(Ordering::Acquire).checked_sub(now)?;
        let core = self.owner.load(Ordering::Acquire).checked_sub(1)?;
        if remaining == 0 {
            return None;
        }
        let value = if imm == crate::Svc::GetCurrentProcessorNumber as u32 {
            u64::from(core)
        } else if imm == crate::Svc::SleepThread as u32
            && (-2..=0).contains(&(x0 as i64))
            && self.waiting.load(Ordering::Acquire) & (1 << core) == 0
        {
            std::sync::atomic::fence(Ordering::SeqCst);
            x0
        } else {
            return None;
        };
        Some((value, remaining))
    }
}

impl Kernel {
    pub fn dispatch_lease(&mut self, id: ThreadId) -> Option<DispatchLease> {
        let horizon = self.native_horizon.clone();
        let t = self.threads.get_mut(id)?;
        Some(DispatchLease {
            owner: t.native_owner.get_or_insert_with(Default::default).clone(),
            horizon,
            waiting: self.cores.waiting_mask.clone(),
        })
    }

    pub(crate) fn confirm_native_owner(&self, id: ThreadId) {
        let Some(t) = self.threads.get(id) else {
            return;
        };
        if let Some(owner) = &t.native_owner {
            owner.store(
                t.current_core
                    .filter(|_| t.phase == Phase::Running && t.prefix.preempt == 0)
                    .map_or(0, |core| core.index() + 1),
                Ordering::Release,
            );
        }
    }

    pub(crate) fn revoke_native_owner(&self, id: ThreadId) {
        if let Some(owner) = self.threads.get(id).and_then(|t| t.native_owner.as_ref()) {
            owner.store(0, Ordering::Release);
        }
    }

    /// 'now_ns' is the last actual drive, not the time this view is published.
    /// Non-driving operations can narrow this horizon, never renew it.
    pub fn publish_dispatch_horizon(&self, healthy: bool, quantum: u64) {
        let horizon = if healthy
            && self.process_exit.is_none()
            && self.cores.preempt == Some(PreemptMode::InheritOnly)
            && self.cores.gate == Some(CoreGate::OneThreadPerCore)
            && self.progress.is_empty()
        {
            self.now_ns
                .saturating_add(quantum)
                .min(self.timers.next_deadline())
        } else {
            0
        };
        if self.native_horizon.load(Ordering::Relaxed) != horizon {
            self.native_horizon.store(horizon, Ordering::Release);
        }
    }
}
