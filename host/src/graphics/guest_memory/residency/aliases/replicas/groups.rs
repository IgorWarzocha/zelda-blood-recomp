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

    #[inline]
    pub(in crate::graphics::guest_memory::residency::aliases) fn group_exclusive_ready(
        &self,
        group: rows::Group<'_>,
    ) -> bool {
        self.exclusive_identity != 0
            && !group.read_only()
            && group.effect.exclusive_ready.load(Ordering::Relaxed) == self.exclusive_identity
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn advance_exclusive_prefix(&mut self) {
        self.exclusive_identity = NEXT_OWNER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("alias replica exclusive identity exhausted");
    }

    pub(in crate::graphics::guest_memory::residency::aliases) fn admit_exclusive_group(
        &mut self,
        group: rows::Group<'_>,
    ) -> bool {
        if group.read_only() || group.len() == 0 {
            return false;
        }
        if self.exclusive_identity == 0 {
            self.advance_exclusive_prefix();
        }
        let identity = Arc::as_ptr(&group.effect.exclusive_ready) as usize;
        // Verify all accesses are clean and all writers are currently Exclusive before subscribing.
        for access in group.all() {
            let image = &access.image;
            let Some(current) = self
                .ready
                .get(&(Arc::as_ptr(&image.geometry) as usize))
                .filter(|r| {
                    r.surface == image.surface.identity()
                        && r.damage.is_clean()
                        && (!access.write || r.producer == Producer::Exclusive)
                })
            else {
                return false;
            };
            let _ = current;
        }
        for access in group.all() {
            let image = &access.image;
            let current = self
                .ready
                .get_mut(&(Arc::as_ptr(&image.geometry) as usize))
                .unwrap();
            let at = match current
                .exclusive_writers
                .binary_search_by_key(&identity, |w| w.as_ptr() as usize)
            {
                Ok(_) => continue,
                Err(at) => at,
            };
            if current.exclusive_writers.len() == current.exclusive_writers.capacity()
                && !current.exclusive_writers.is_empty()
            {
                let excl_id = self.exclusive_identity;
                current.exclusive_writers.retain(|w| {
                    w.upgrade()
                        .is_some_and(|flag| flag.load(Ordering::Relaxed) == excl_id)
                });
                let at = match current
                    .exclusive_writers
                    .binary_search_by_key(&identity, |w| w.as_ptr() as usize)
                {
                    Ok(_) => continue,
                    Err(at) => at,
                };
                if current.exclusive_writers.len() < 64 {
                    current
                        .exclusive_writers
                        .insert(at, Arc::downgrade(&group.effect.exclusive_ready));
                } else {
                    return false;
                }
            } else {
                current
                    .exclusive_writers
                    .insert(at, Arc::downgrade(&group.effect.exclusive_ready));
            }
        }
        group
            .effect
            .exclusive_ready
            .store(self.exclusive_identity, Ordering::Relaxed);
        true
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
            let at = match current
                .readers
                .binary_search_by_key(&identity, |reader| reader.as_ptr() as usize)
            {
                Ok(_) => continue,
                Err(at) => at,
            };
            let at = if current.readers.len() == current.readers.capacity() {
                if !current.readers.is_empty() {
                    current.readers.retain(|reader| {
                        reader
                            .upgrade()
                            .is_some_and(|flag| flag.load(Ordering::Relaxed) == self.identity)
                    });
                }
                if current.readers.len() < current.readers.capacity() {
                    match current
                        .readers
                        .binary_search_by_key(&identity, |reader| reader.as_ptr() as usize)
                    {
                        Ok(_) => continue,
                        Err(at) => at,
                    }
                } else {
                    let old = current.readers.capacity();
                    let mut more = old
                        .max(4)
                        .min(MEMBERSHIP_LIMIT.saturating_sub(self.membership_slots));
                    if more == 0 {
                        // Capacity reached: sweep globally to reclaim stale slots.
                        self.membership_slots = 0;
                        for replica in self.ready.values_mut() {
                            if !replica.readers.is_empty() {
                                replica.readers.retain(|reader| {
                                    reader.upgrade().is_some_and(|flag| {
                                        flag.load(Ordering::Relaxed) == self.identity
                                    })
                                });
                                if replica.readers.is_empty() {
                                    replica.readers = Vec::new();
                                }
                                self.membership_slots += replica.readers.capacity();
                            }
                        }
                        let current = self
                            .ready
                            .get_mut(&(Arc::as_ptr(&image.geometry) as usize))
                            .unwrap();
                        more = old
                            .max(4)
                            .min(MEMBERSHIP_LIMIT.saturating_sub(self.membership_slots));
                        if more == 0 {
                            return false;
                        }
                        current.readers.reserve_exact(more);
                        self.membership_slots += current.readers.capacity() - old;
                        match current
                            .readers
                            .binary_search_by_key(&identity, |reader| reader.as_ptr() as usize)
                        {
                            Ok(_) => continue,
                            Err(at) => at,
                        }
                    } else {
                        current.readers.reserve_exact(more);
                        self.membership_slots += current.readers.capacity() - old;
                        at
                    }
                }
            } else {
                at
            };
            let current = self
                .ready
                .get_mut(&(Arc::as_ptr(&image.geometry) as usize))
                .unwrap();
            current
                .readers
                .insert(at, Arc::downgrade(&group.effect.ready));
        }
        group.effect.ready.store(self.identity, Ordering::Relaxed);
        true
    }
}
