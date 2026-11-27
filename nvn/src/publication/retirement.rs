//! Optional dormant input owners can release storage before an arena fallback.
//! The index is weak and bounded; callbacks never execute under its lock.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{
            AtomicBool, AtomicU64, AtomicUsize,
            Ordering::{Acquire, Relaxed},
        },
    },
};

/// An original logical owner may revoke only its optional input products.
/// Current native consumers retain their independent physical leases. None
/// means the owner is borrowed now; Some reports whether a product was released.
pub trait DormantInputs: Send + Sync {
    fn reclaim(&self, receipt: &Arc<AtomicBool>) -> Option<bool>;
}

struct Candidate {
    owner: Weak<dyn DormantInputs>,
    receipt: Weak<AtomicBool>,
}

impl Candidate {
    fn live(&self) -> bool {
        self.owner.strong_count() != 0
            && self
                .receipt
                .upgrade()
                .is_some_and(|receipt| receipt.load(Acquire))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Origin {
    Control,
    FirstPacket,
    RetryPacket,
}

#[derive(Default)]
pub(super) struct Retirement {
    entries: Mutex<VecDeque<Candidate>>,
    sweep: Mutex<()>,
    pending: AtomicUsize,
    nominated: [AtomicU64; 3],
    reclaimed: AtomicU64,
    busy: AtomicU64,
    expired: AtomicU64,
    refused: [AtomicU64; 3],
    index_sweeps: AtomicU64,
    storage_sweeps: AtomicU64,
}
impl Retirement {
    // A weak nomination is metadata, never another physical storage owner.
    const LIMIT: usize = 16_384;
    const BATCH: usize = 32;

    pub(super) fn has_room(&self) -> bool {
        self.pending.load(Relaxed) < Self::LIMIT
    }

    pub(super) fn nominate(
        &self,
        owner: &Arc<dyn DormantInputs>,
        receipt: &Arc<AtomicBool>,
        origin: Origin,
    ) -> bool {
        let mut entries = self.entries.lock().unwrap();
        for _ in 0..Self::BATCH {
            if entries.front().is_none_or(Candidate::live) {
                break;
            }
            entries.pop_front();
            self.pending.fetch_sub(1, Relaxed);
            self.expired.fetch_add(1, Relaxed);
        }
        if self
            .pending
            .try_update(Relaxed, Relaxed, |n| (n < Self::LIMIT).then_some(n + 1))
            .is_err()
        {
            self.refused[origin as usize].fetch_add(1, Relaxed);
            return false;
        }
        entries.push_back(Candidate {
            owner: Arc::downgrade(owner),
            receipt: Arc::downgrade(receipt),
        });
        self.nominated[origin as usize].fetch_add(1, Relaxed);
        true
    }

    /// Metadata pressure removes stale nominations only. Physical pressure may
    /// call live owners without holding the nomination mutex.
    pub(super) fn reclaim(&self, storage_pressure: bool) -> bool {
        let index_pressure = || self.pending.load(Relaxed) >= Self::LIMIT - Self::BATCH;
        if !storage_pressure && !index_pressure() {
            return false;
        }
        let Ok(_sweep) = self.sweep.try_lock() else {
            return false;
        };
        if !storage_pressure && !index_pressure() {
            return false;
        }
        if !storage_pressure {
            let mut entries = self.entries.lock().unwrap();
            self.index_sweeps.fetch_add(1, Relaxed);
            for _ in 0..entries.len().min(Self::BATCH) {
                let entry = entries.pop_front().unwrap();
                if entry.live() {
                    entries.push_back(entry);
                } else {
                    self.pending.fetch_sub(1, Relaxed);
                    self.expired.fetch_add(1, Relaxed);
                }
            }
            return false;
        }
        let entries: Vec<_> = {
            let mut entries = self.entries.lock().unwrap();
            let count = entries.len().min(Self::BATCH);
            entries.drain(..count).collect()
        };
        if entries.is_empty() {
            return false;
        }
        self.storage_sweeps.fetch_add(1, Relaxed);
        let mut returned = false;
        for entry in entries {
            let Some(receipt) = entry.receipt.upgrade().filter(|r| r.load(Acquire)) else {
                self.pending.fetch_sub(1, Relaxed);
                self.expired.fetch_add(1, Relaxed);
                continue;
            };
            let Some(owner) = entry.owner.upgrade() else {
                self.pending.fetch_sub(1, Relaxed);
                self.expired.fetch_add(1, Relaxed);
                continue;
            };
            match owner.reclaim(&receipt) {
                Some(true) => {
                    returned = true;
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
        returned
    }
}
impl std::fmt::Display for Retirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let nominated = self
            .nominated
            .each_ref()
            .map(|counter| counter.load(Relaxed));
        let refused = self.refused.each_ref().map(|counter| counter.load(Relaxed));
        write!(
            f,
            "dormant_nominations={} dormant_reclaimed={} dormant_busy={} dormant_expired={} dormant_refused={} dormant_pending={} dormant_index_sweeps={} dormant_storage_sweeps={} dormant_control_nominated={} dormant_control_refused={} dormant_packet_first_nominated={} dormant_packet_first_refused={} dormant_packet_retry_nominated={} dormant_packet_retry_refused={}",
            nominated.iter().sum::<u64>(),
            self.reclaimed.load(Relaxed),
            self.busy.load(Relaxed),
            self.expired.load(Relaxed),
            refused.iter().sum::<u64>(),
            self.pending.load(Relaxed),
            self.index_sweeps.load(Relaxed),
            self.storage_sweeps.load(Relaxed),
            nominated[Origin::Control as usize],
            refused[Origin::Control as usize],
            nominated[Origin::FirstPacket as usize],
            refused[Origin::FirstPacket as usize],
            nominated[Origin::RetryPacket as usize],
            refused[Origin::RetryPacket as usize],
        )
    }
}
