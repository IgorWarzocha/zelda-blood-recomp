//! Mutex waiters indexed by address and by creation order for direct donation.

use crate::{ThreadId, address_queue::AddressQueue};
use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub(crate) struct LockQueue {
    addresses: AddressQueue,
    donors: BTreeSet<u64>,
}

impl LockQueue {
    pub(crate) fn insert(&mut self, address: u64, id: ThreadId) {
        assert!(self.donors.insert(id.raw()), "duplicate lock donor");
        self.addresses.insert(address, id);
    }

    pub(crate) fn remove(&mut self, address: u64, id: ThreadId) {
        self.addresses.remove(address, id);
        assert!(self.donors.remove(&id.raw()), "missing lock donor");
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.donors.is_empty()
    }

    pub(crate) fn len(&self, address: u64) -> usize {
        self.addresses.len(address)
    }

    pub(crate) fn ids(&self, address: u64) -> impl Iterator<Item = ThreadId> + '_ {
        self.addresses.ids(address)
    }

    pub(crate) fn donors(&self) -> impl Iterator<Item = ThreadId> + '_ {
        // Membership alone survives operations. Owner words and effective
        // priorities must still be observed afresh at each scheduling decision.
        self.donors.iter().copied().map(ThreadId::from_raw)
    }
}
