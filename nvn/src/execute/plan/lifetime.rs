//! Resource owners revoke cached shapes. Registrations belong to cached
//! variants, so eviction removes weak index rows as well as retained leases.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Links(Arc<Mutex<Live>>);

#[derive(Default)]
struct Live {
    retired: bool,
    plans: slab::Slab<Weak<dyn Fn() + Send + Sync>>,
}

pub(crate) struct Lease {
    owner: Weak<Mutex<Live>>,
    slot: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut live = owner.lock().unwrap();
        // Only this lease can return its slot. Retirement takes the
        // entire slab and permanently closes admission on this owner.
        if !live.retired {
            live.plans.remove(self.slot);
        }
    }
}

impl Links {
    fn watch(&self, revoke: &Arc<dyn Fn() + Send + Sync>) -> Option<Lease> {
        let mut live = self.0.lock().unwrap();
        if live.retired {
            return None;
        }
        let slot = live.plans.insert(Arc::downgrade(revoke));
        Some(Lease {
            owner: Arc::downgrade(&self.0),
            slot,
        })
    }

    pub(crate) fn retire(&self) {
        let plans = {
            let mut live = self.0.lock().unwrap();
            live.retired = true;
            std::mem::take(&mut live.plans)
        };
        // Cold admission takes plan -> resource. Never invert those locks.
        for revoke in plans.into_iter().filter_map(|(_, p)| p.upgrade()) {
            revoke();
        }
    }
}

/// One cached product needs one revocation link per original resource owner.
#[derive(Default)]
pub(crate) struct Watch<'a> {
    owners: HashMap<usize, (&'a Links, u64)>,
    requests: usize,
}

impl<'a> Watch<'a> {
    fn add(&mut self, owner: &'a Links, bytes: u64) {
        self.requests += 1;
        self.owners
            .entry(Arc::as_ptr(&owner.0) as usize)
            .and_modify(|(_, old)| *old = (*old).max(bytes))
            .or_insert((owner, bytes));
    }

    pub(crate) fn buffer(&mut self, slice: &'a crate::PhysicalSlice, retained: bool) {
        let buffer = &slice.span.buffer;
        self.add(
            &buffer.plans,
            if retained { buffer.memory.bytes } else { 0 },
        )
    }

    pub(super) fn image(&mut self, image: &'a crate::Surface) {
        self.add(&image.0.plans, image.allocation_bytes())
    }

    pub(super) fn image_identity(&mut self, image: &'a crate::Surface) {
        self.add(&image.0.plans, 0)
    }

    pub(super) fn footprints(&self) -> impl Iterator<Item = (usize, u64)> + '_ {
        self.owners
            .iter()
            .filter_map(|(&key, &(_, bytes))| (bytes != 0).then_some((key, bytes)))
    }

    pub(super) fn len(&self) -> usize {
        self.owners.len()
    }

    pub(super) fn register(self, revoke: &Arc<dyn Fn() + Send + Sync>) -> Option<Vec<Lease>> {
        stats::watch_owners(self.requests, self.owners.len());
        self.owners
            .values()
            .map(|(owner, _)| owner.watch(revoke))
            .collect()
    }
}

impl crate::Pool {
    /// Retire cached input shapes at the original guest pool lifetime cut.
    /// Existing submissions and admitted invocations retain their own leases.
    pub fn retire_launch_plans(&self) {
        self.0.plans.retire();
    }
}

impl crate::Surface {
    /// Retire cached bind/attachment shapes for this physical image incarnation.
    pub fn retire_launch_plans(&self) {
        self.0.plans.retire();
    }
}
