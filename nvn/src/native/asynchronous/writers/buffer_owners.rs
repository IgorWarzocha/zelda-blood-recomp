//! Immutable retained backing envelopes select live Shadow admission checks.
use super::intervals::tree::Tree;
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::pools::BufferOwner;
use std::collections::BTreeMap;
use std::sync::{
    Weak,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct BufferOwners {
    owners: BTreeMap<u64, (Span, BufferOwner)>,
    serials: BTreeMap<u64, Tree>,
    cpu: Tree,
    // Every Shadow in this runtime's renderer shares the pool fault latch.
    faulted: Weak<AtomicBool>,
}

impl BufferOwners {
    fn register(
        &mut self,
        span: Span,
        owner: BufferOwner,
        faulted: &Arc<AtomicBool>,
    ) -> Result<(), Error> {
        let cpu = span
            .cpu_address
            .map(|base| {
                base.checked_add(span.size)
                    .map(|end| (base, end))
                    .ok_or(Error::Argument)
            })
            .transpose()?;
        self.owners.retain(|&id, (span, owner)| {
            if owner.alive() {
                return true;
            }
            let tree = self
                .serials
                .get_mut(&span.serial)
                .expect("indexed buffer owner");
            tree.remove(span.offset, id);
            if tree.is_empty() {
                self.serials.remove(&span.serial);
            }
            if let Some(base) = span.cpu_address {
                self.cpu.remove(base, id);
            }
            false
        });
        let id = self
            .owners
            .last_key_value()
            .map_or(Some(0), |(&last, _)| last.checked_add(1))
            .ok_or(Error::Argument)?;
        let faulted = Arc::downgrade(faulted);
        if !self.owners.is_empty() && !self.faulted.ptr_eq(&faulted) {
            return Err(Error::Argument);
        }
        self.faulted = faulted;
        self.serials.entry(span.serial).or_default().insert(
            span.offset,
            span.offset.saturating_add(span.size),
            id,
        );
        if let Some((base, end)) = cpu {
            self.cpu.insert(base, end, id);
        }
        self.owners.insert(id, (span, owner));
        Ok(())
    }

    fn matching(&self, spans: &[Span]) -> Vec<BufferOwner> {
        let mut ids = Vec::new();
        for span in spans {
            if let Some(tree) = self.serials.get(&span.serial) {
                tree.visit_crossing_ids(
                    (span.offset, span.offset.saturating_add(span.size)),
                    |id| ids.push(id),
                );
            }
            if let Some(base) = span.cpu_address {
                self.cpu
                    .visit_crossing_ids((base, base.saturating_add(span.size)), |id| ids.push(id));
            }
        }
        self.owners_by_id(ids)
    }

    fn matching_cpu(&self, ranges: &[(u64, u64)]) -> Result<Vec<BufferOwner>, Error> {
        // An unrelated pool may have faulted before the coordinator observes
        // the failure. Indexing away unrelated Shadows must not hide it.
        if self
            .faulted
            .upgrade()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut ids = Vec::new();
        for &(lo, hi) in ranges {
            if lo < hi {
                self.cpu.visit_crossing_ids((lo, hi), |id| ids.push(id));
            }
        }
        Ok(self.owners_by_id(ids))
    }

    fn owners_by_id(&self, mut ids: Vec<u64>) -> Vec<BufferOwner> {
        // Preserve original registration order, including separate retained
        // owners of the same backing, but check each registration only once.
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter()
            .map(|id| self.owners[&id].1.clone())
            .collect()
    }
}

impl Coordinator {
    /// Copy weak owner identities, releasing the ledger before any Shadow
    /// query: publication can acquire this coordinator while holding a Shadow.
    pub(in crate::native::asynchronous) fn buffer_owner_snapshot(
        &self,
    ) -> Result<Vec<BufferOwner>, Error> {
        let owners = self.buffer_owners.lock().map_err(|_| poisoned())?;
        Ok(owners
            .owners
            .values()
            .map(|(_, owner)| owner.clone())
            .collect())
    }

    pub(super) fn buffer_owner_candidates(
        &self,
        spans: &[Span],
    ) -> Result<Vec<BufferOwner>, Error> {
        Ok(self
            .buffer_owners
            .lock()
            .map_err(|_| poisoned())?
            .matching(spans))
    }

    pub(super) fn buffer_owner_cpu_candidates(
        &self,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<BufferOwner>, Error> {
        self.buffer_owners
            .lock()
            .map_err(|_| poisoned())?
            .matching_cpu(ranges)
    }
}

impl DeviceSession {
    pub(in crate::native) fn register_buffer_owner(
        &self,
        span: Span,
        owner: BufferOwner,
        faulted: &Arc<AtomicBool>,
    ) -> Result<(), Error> {
        self.shared
            .sync
            .writers
            .buffer_owners
            .lock()
            .map_err(|_| poisoned())?
            .register(span, owner, faulted)
    }
}
