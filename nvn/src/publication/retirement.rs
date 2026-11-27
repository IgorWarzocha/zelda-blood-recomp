//! Optional dormant input owners can release storage before an arena fallback.
//! The index is weak and bounded; callbacks never execute under its lock.
use std::{
    collections::{BTreeMap, VecDeque},
    ops::Bound::{Excluded, Unbounded},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{
            AtomicU8, AtomicU64, AtomicUsize,
            Ordering::{AcqRel, Acquire, Relaxed},
        },
    },
};

/// An original logical owner may revoke only its optional input products.
/// Current native consumers retain their independent physical leases. None
/// means the owner is borrowed now; Some reports whether a product was released.
pub trait DormantInputs: Send + Sync {
    fn reclaim(&self, receipt: &Arc<DormantReceipt>) -> Option<bool>;
}

/// One exact retired control slot, shared by all its stage nominations. Its
/// indexed members are weak and never own physical publications.
pub struct DormantReceipt {
    id: u64,
    state: AtomicU8,
    index: OnceLock<Weak<Retirement>>,
}

const LIVE: u8 = 1;
const INDEXED: u8 = 2;

impl Default for DormantReceipt {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT
            .try_update(Relaxed, Relaxed, |id| id.checked_add(1))
            .expect("dormant publication receipt identity exhausted");
        Self {
            id,
            state: AtomicU8::new(LIVE),
            index: OnceLock::new(),
        }
    }
}

impl DormantReceipt {
    pub fn live(&self) -> bool {
        self.state.load(Acquire) & LIVE != 0
    }

    /// Revoke eligibility inside the original control book transaction.
    pub fn revoke(&self) {
        self.state.fetch_and(!LIVE, AcqRel);
    }

    /// Unlink the whole weak group after unlocking the control book. Members
    /// already lent to a sweep keep their credits until that sweep returns.
    pub fn release(&self) {
        debug_assert!(!self.live());
        if let Some(index) = self.index.get().and_then(Weak::upgrade) {
            index.withdraw(self.id);
        }
    }

    fn attach(&self, index: &Arc<Retirement>) -> bool {
        let registered = self.index.get_or_init(|| Arc::downgrade(index));
        if registered.as_ptr() != Arc::as_ptr(index) {
            return false;
        }
        // Commit the original index before admitting its first ticket. Revoke
        // sees INDEXED, or wins before this transition and prevents admission.
        let state = self.state.load(Acquire);
        let state = if state == LIVE {
            self.state.fetch_or(INDEXED, AcqRel)
        } else {
            state
        };
        state & LIVE != 0
    }
}

struct Group {
    receipt: Weak<DormantReceipt>,
    owners: VecDeque<Weak<dyn DormantInputs>>,
}

#[derive(Default)]
struct Index {
    groups: BTreeMap<u64, Group>,
    after: Option<u64>,
}

impl Index {
    fn take(&mut self, limit: usize) -> Vec<Group> {
        let mut batch = Vec::new();
        let mut remaining = limit;
        while remaining != 0 {
            let Some(id) = self
                .after
                .and_then(|id| self.groups.range((Excluded(id), Unbounded)).next())
                .or_else(|| self.groups.first_key_value())
                .map(|(&id, _)| id)
            else {
                break;
            };
            self.after = Some(id);
            let group = self.groups.get_mut(&id).unwrap();
            let lent = if group.owners.len() <= remaining {
                self.groups.remove(&id).unwrap()
            } else {
                let owners = group.owners.drain(..remaining).collect();
                // Bound allocated index capacity, not just the queue length.
                if group.owners.capacity() > 4.max(group.owners.len() * 2) {
                    group.owners.shrink_to_fit();
                }
                Group {
                    receipt: group.receipt.clone(),
                    owners,
                }
            };
            remaining -= lent.owners.len();
            batch.push(lent);
        }
        batch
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
    entries: Mutex<Index>,
    sweep: Mutex<()>,
    pending: AtomicUsize,
    nominated: [AtomicU64; 3],
    reclaimed: AtomicU64,
    busy: AtomicU64,
    expired: AtomicU64,
    revoked: AtomicU64,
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
        self: &Arc<Self>,
        owner: &Arc<dyn DormantInputs>,
        receipt: &Arc<DormantReceipt>,
        origin: Origin,
    ) -> bool {
        let mut entries = self.entries.lock().unwrap();
        if !receipt.attach(self) {
            return false;
        }
        if self
            .pending
            .try_update(Relaxed, Relaxed, |n| (n < Self::LIMIT).then_some(n + 1))
            .is_err()
        {
            self.refused[origin as usize].fetch_add(1, Relaxed);
            return false;
        }
        entries
            .groups
            .entry(receipt.id)
            .or_insert_with(|| Group {
                receipt: Arc::downgrade(receipt),
                owners: VecDeque::new(),
            })
            .owners
            .push_back(Arc::downgrade(owner));
        self.nominated[origin as usize].fetch_add(1, Relaxed);
        true
    }

    fn withdraw(&self, id: u64) {
        let mut entries = self.entries.lock().unwrap();
        let group = entries.groups.remove(&id);
        if let Some(group) = &group {
            self.pending.fetch_sub(group.owners.len(), Relaxed);
            self.revoked.fetch_add(group.owners.len() as u64, Relaxed);
        }
        drop(entries);
        // A last weak site allocation can disappear here, outside the index.
        drop(group);
    }

    fn expire(&self, count: usize) {
        self.pending.fetch_sub(count, Relaxed);
        self.expired.fetch_add(count as u64, Relaxed);
    }

    fn requeue(
        &self,
        receipt: &Arc<DormantReceipt>,
        mut owners: VecDeque<Weak<dyn DormantInputs>>,
    ) {
        if owners.is_empty() {
            return;
        }
        if owners.capacity() > 4.max(owners.len() * 2) {
            owners.shrink_to_fit();
        }
        let mut entries = self.entries.lock().unwrap();
        if !receipt.live() {
            drop(entries);
            self.expire(owners.len());
            return;
        }
        match entries.groups.entry(receipt.id) {
            std::collections::btree_map::Entry::Occupied(mut group) => {
                group.get_mut().owners.extend(owners);
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Group {
                    receipt: Arc::downgrade(receipt),
                    owners,
                });
            }
        }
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
        let groups = self.entries.lock().unwrap().take(Self::BATCH);
        if groups.is_empty() {
            return false;
        }
        if storage_pressure {
            self.storage_sweeps.fetch_add(1, Relaxed);
        } else {
            self.index_sweeps.fetch_add(1, Relaxed);
        }
        let mut returned = false;
        for group in groups {
            let Some(receipt) = group.receipt.upgrade().filter(|r| r.live()) else {
                self.expire(group.owners.len());
                continue;
            };
            let mut owners = group.owners;
            if !storage_pressure {
                let old = owners.len();
                owners.retain(|entry| entry.strong_count() != 0);
                self.expire(old - owners.len());
                self.requeue(&receipt, owners);
                continue;
            }
            let initial = owners.len();
            let mut expired = 0;
            let mut reclaimed = 0;
            for _ in 0..initial {
                let entry = owners.pop_front().unwrap();
                let Some(owner) = entry.upgrade() else {
                    expired += 1;
                    continue;
                };
                match owner.reclaim(&receipt) {
                    Some(true) => reclaimed += 1,
                    Some(false) => expired += 1,
                    None => owners.push_back(entry),
                }
            }
            self.expire(expired);
            self.pending.fetch_sub(reclaimed, Relaxed);
            self.reclaimed.fetch_add(reclaimed as u64, Relaxed);
            returned |= reclaimed != 0;
            self.busy.fetch_add(owners.len() as u64, Relaxed);
            self.requeue(&receipt, owners);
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
            "dormant_nominations={} dormant_reclaimed={} dormant_busy={} dormant_expired={} dormant_revoked={} dormant_refused={} dormant_pending={} dormant_index_sweeps={} dormant_storage_sweeps={} dormant_control_nominated={} dormant_control_refused={} dormant_packet_first_nominated={} dormant_packet_first_refused={} dormant_packet_retry_nominated={} dormant_packet_retry_refused={}",
            nominated.iter().sum::<u64>(),
            self.reclaimed.load(Relaxed),
            self.busy.load(Relaxed),
            self.expired.load(Relaxed),
            self.revoked.load(Relaxed),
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
