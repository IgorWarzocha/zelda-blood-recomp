//! Resource owners revoke cached shapes. Registrations belong to cached
//! variants, so eviction removes weak index rows as well as retained leases.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Links(Arc<Mutex<Live>>);

#[derive(Default)]
struct Live {
    retired: bool,
    plans: HashMap<usize, Weak<dyn Fn() + Send + Sync>>,
}

pub(crate) struct Lease {
    owner: Weak<Mutex<Live>>,
    plan: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut live = owner.lock().unwrap();
        live.plans.remove(&self.plan);
    }
}

impl Links {
    fn watch(&self, revoke: &Arc<dyn Fn() + Send + Sync>) -> Option<Lease> {
        let mut live = self.0.lock().unwrap();
        if live.retired {
            return None;
        }
        let id = Arc::as_ptr(revoke) as *const () as usize;
        live.plans.insert(id, Arc::downgrade(revoke));
        Some(Lease {
            owner: Arc::downgrade(&self.0),
            plan: id,
        })
    }

    pub(crate) fn retire(&self) {
        let plans = {
            let mut live = self.0.lock().unwrap();
            live.retired = true;
            std::mem::take(&mut live.plans)
        };
        // Cold admission takes plan -> resource. Never invert those locks.
        for revoke in plans.into_values().filter_map(|p| p.upgrade()) {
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

    pub(crate) fn buffer(&mut self, slice: &'a crate::PhysicalSlice) {
        let buffer = &slice.span.buffer;
        self.add(&buffer.plans, buffer.size)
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

impl Binding {
    pub(super) fn watch_into<'a>(&'a self, watch: &mut Watch<'a>) {
        for image in self.images.iter() {
            watch.image(&image.surface);
        }
        for material in self.materials.iter().flatten() {
            material.watch_launch_plan(watch);
        }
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
