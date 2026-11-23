//! Optional dormant input owners can release storage before an arena fallback.
//! The index is weak and bounded; callbacks never execute under its lock.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

/// An original logical owner may revoke only its optional input products.
/// Current native consumers retain their independent physical leases. None
/// means the owner is borrowed now; Some reports whether a product was released.
pub trait DormantInputs: Send + Sync {
    fn reclaim(&self) -> Option<bool>;
}

#[derive(Default)]
pub(super) struct Retirement {
    entries: Mutex<VecDeque<Weak<dyn DormantInputs>>>,
    pending: AtomicUsize,
    nominated: AtomicU64,
    reclaimed: AtomicU64,
    busy: AtomicU64,
    expired: AtomicU64,
    refused: AtomicU64,
}
impl Retirement {
    // A weak nomination is metadata, never another physical storage owner.
    const LIMIT: usize = 16_384;

    pub fn nominate(&self, owner: &Arc<dyn DormantInputs>) -> bool {
        let mut entries = self.entries.lock().unwrap();
        for _ in 0..32 {
            if entries
                .front()
                .is_none_or(|entry| entry.strong_count() != 0)
            {
                break;
            }
            entries.pop_front();
            self.pending.fetch_sub(1, Relaxed);
            self.expired.fetch_add(1, Relaxed);
        }
        if self
            .pending
            .fetch_update(Relaxed, Relaxed, |n| (n < Self::LIMIT).then_some(n + 1))
            .is_err()
        {
            self.refused.fetch_add(1, Relaxed);
            return false;
        }
        entries.push_back(Arc::downgrade(owner));
        self.nominated.fetch_add(1, Relaxed);
        true
    }

    pub fn reclaim(&self) {
        let entries: Vec<_> = {
            let mut entries = self.entries.lock().unwrap();
            let count = entries.len().min(32);
            entries.drain(..count).collect()
        };
        for entry in entries {
            let Some(owner) = entry.upgrade() else {
                self.pending.fetch_sub(1, Relaxed);
                self.expired.fetch_add(1, Relaxed);
                continue;
            };
            match owner.reclaim() {
                Some(true) => {
                    self.pending.fetch_sub(1, Relaxed);
                    self.reclaimed.fetch_add(1, Relaxed);
                }
                Some(false) => {
                    self.pending.fetch_sub(1, Relaxed);
                    self.expired.fetch_add(1, Relaxed);
                }
                None => {
                    self.busy.fetch_add(1, Relaxed);
                    self.entries.lock().unwrap().push_back(entry);
                }
            }
        }
    }
}
impl std::fmt::Display for Retirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "dormant_nominations={} dormant_reclaimed={} dormant_busy={} dormant_expired={} dormant_refused={} dormant_pending={}",
            self.nominated.load(Relaxed),
            self.reclaimed.load(Relaxed),
            self.busy.load(Relaxed),
            self.expired.load(Relaxed),
            self.refused.load(Relaxed),
            self.pending.load(Relaxed)
        )
    }
}
