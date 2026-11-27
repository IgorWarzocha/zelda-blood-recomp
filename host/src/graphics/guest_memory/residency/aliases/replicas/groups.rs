//! The original effect owns its readiness flag. Exact replica invalidation
//! clears that flag without a second cache or composed certificate hierarchy.
use super::*;

const MEMBERSHIP_LIMIT: usize = 16 * 1024 * 1024 / std::mem::size_of::<Weak<AtomicU64>>();
static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

impl Replicas {
    pub(in crate::graphics::guest_memory::residency::aliases) fn group_ready(
        &self,
        group: rows::Group<'_>,
    ) -> bool {
        self.identity != 0 && group.effect.ready.load(Ordering::Relaxed) == self.identity
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn group_link_bytes(&self) -> usize {
        self.membership_slots * std::mem::size_of::<Weak<AtomicU64>>()
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn admit_group(
        &mut self,
        group: rows::Group<'_>,
    ) -> bool {
        if !group.read_only() || group.len() == 0 {
            return false;
        }
        if self.identity == 0 {
            self.identity = NEXT_OWNER
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("alias replica owner identity exhausted");
        }
        self.group_admissions += 1;
        if self.group_admissions.is_multiple_of(512) {
            self.membership_slots = 0;
            for replica in self.ready.values_mut() {
                replica.readers.retain(|reader| {
                    reader
                        .upgrade()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed) == self.identity)
                });
                if replica.readers.is_empty() {
                    replica.readers = Vec::new();
                }
                self.membership_slots += replica.readers.capacity();
            }
        }
        let identity = Arc::as_ptr(&group.effect.ready) as usize;
        for access in group.all().filter(|a| a.read) {
            let image = &access.image;
            let Some(current) = self
                .ready
                .get_mut(&(Arc::as_ptr(&image.geometry) as usize))
                .filter(|r| r.surface == image.surface.identity() && r.damage.is_clean())
            else {
                return false;
            };
            // Invalidating one dependency clears the shared flag, but other
            // replicas retain its original link. Their Weak pins its identity
            // even while the flag is false, so that link can be reused safely.
            let Err(at) = current
                .readers
                .binary_search_by_key(&identity, |reader| reader.as_ptr() as usize)
            else {
                continue;
            };
            if current.readers.len() == current.readers.capacity() {
                let old = current.readers.capacity();
                let more = old
                    .max(4)
                    .min(MEMBERSHIP_LIMIT.saturating_sub(self.membership_slots));
                if more == 0 {
                    return false;
                }
                current.readers.reserve_exact(more);
                self.membership_slots += current.readers.capacity() - old;
            }
            current
                .readers
                .insert(at, Arc::downgrade(&group.effect.ready));
        }
        group.effect.ready.store(self.identity, Ordering::Relaxed);
        true
    }
}
