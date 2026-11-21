//! A worker can renew an island grant against the scheduler drive already
//! performed by a peer. Core ownership alone is not a timer or progress proof.
use crate::{CoreGate, Kernel, Phase, PreemptMode, ThreadId};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Clone, Debug)]
pub struct DispatchLease {
    owner: Arc<AtomicBool>,
    horizon: Arc<AtomicU64>,
}

impl DispatchLease {
    pub fn remaining(&self, now: u64) -> u64 {
        let end = self.horizon.load(Ordering::Acquire);
        if self.owner.load(Ordering::Acquire) {
            end.saturating_sub(now)
        } else {
            0
        }
    }
}

impl Kernel {
    pub fn dispatch_lease(&mut self, id: ThreadId) -> Option<DispatchLease> {
        let horizon = self.native_horizon.clone();
        let t = self.threads.get_mut(id)?;
        Some(DispatchLease {
            owner: t.native_owner.get_or_insert_with(Default::default).clone(),
            horizon,
        })
    }

    pub(crate) fn confirm_native_owner(&self, id: ThreadId) {
        let Some(t) = self.threads.get(id) else {
            return;
        };
        if let Some(owner) = &t.native_owner {
            owner.store(
                t.phase == Phase::Running && t.current_core.is_some() && t.prefix.preempt == 0,
                Ordering::Release,
            );
        }
    }

    pub(crate) fn revoke_native_owner(&self, id: ThreadId) {
        if let Some(owner) = self.threads.get(id).and_then(|t| t.native_owner.as_ref()) {
            owner.store(false, Ordering::Release);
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
