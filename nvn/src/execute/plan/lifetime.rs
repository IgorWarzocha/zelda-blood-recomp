//! Resource owners revoke cached shapes. Native heap entries check one atomic
//! retired flag lock-free; legacy descriptor sets keep weak callback leases.
use super::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(crate) struct Links {
    retired: Arc<AtomicBool>,
    has_legacy: AtomicBool,
    legacy: OnceLock<Arc<Mutex<Live>>>,
}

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
    #[inline]
    fn flag(&self) -> &Arc<AtomicBool> {
        &self.retired
    }

    fn watch(&self, revoke: &Arc<dyn Fn() + Send + Sync>) -> Option<Lease> {
        let legacy = self
            .legacy
            .get_or_init(|| Arc::new(Mutex::new(Live::default())));
        self.has_legacy.store(true, Ordering::Release);
        let mut live = legacy.lock().unwrap();
        if self.retired.load(Ordering::Acquire) {
            live.retired = true;
            return None;
        }
        if live.retired {
            return None;
        }
        let slot = live.plans.insert(Arc::downgrade(revoke));
        Some(Lease {
            owner: Arc::downgrade(legacy),
            slot,
        })
    }

    pub(crate) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        if !self.has_legacy.load(Ordering::Acquire) {
            return;
        }
        let Some(legacy) = self.legacy.get() else {
            return;
        };
        let plans = {
            let mut live = legacy.lock().unwrap();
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
    owners: Vec<(usize, &'a Links, u64)>,
    deduped: bool,
    requests: usize,
}

impl<'a> Watch<'a> {
    fn add(&mut self, owner: &'a Links, bytes: u64) {
        self.requests += 1;
        if self.owners.is_empty() {
            self.owners.reserve(16);
        }
        let id = Arc::as_ptr(&owner.retired) as usize;
        self.owners.push((id, owner, bytes));
        self.deduped = false;
    }

    fn dedup(&mut self) {
        if self.deduped {
            return;
        }
        self.owners.sort_unstable_by_key(|&(id, _, _)| id);
        let mut out = 0usize;
        for i in 0..self.owners.len() {
            let (id, owner, bytes) = self.owners[i];
            if out > 0 && self.owners[out - 1].0 == id {
                self.owners[out - 1].2 = self.owners[out - 1].2.max(bytes);
            } else {
                self.owners[out] = (id, owner, bytes);
                out += 1;
            }
        }
        self.owners.truncate(out);
        self.deduped = true;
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

    pub(super) fn footprints(&mut self) -> impl Iterator<Item = (usize, u64)> + '_ {
        self.dedup();
        self.owners
            .iter()
            .filter_map(|&(key, _, bytes)| (bytes != 0).then_some((key, bytes)))
    }

    pub(super) fn len(&mut self) -> usize {
        self.dedup();
        self.owners.len()
    }

    pub(super) fn register_flags(&mut self) -> Option<Box<[Arc<AtomicBool>]>> {
        self.dedup();
        let mut flags = Vec::with_capacity(self.owners.len());
        for &(_, owner, _) in &self.owners {
            let flag = owner.flag();
            if flag.load(Ordering::Acquire) {
                return None;
            }
            flags.push(flag.clone());
        }
        Some(flags.into_boxed_slice())
    }

    pub(super) fn register(mut self, revoke: &Arc<dyn Fn() + Send + Sync>) -> Option<Vec<Lease>> {
        self.dedup();
        self.owners
            .iter()
            .map(|&(_, owner, _)| owner.watch(revoke))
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
