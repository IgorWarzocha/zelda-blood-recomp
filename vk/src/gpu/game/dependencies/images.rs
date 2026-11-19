//! A validated recipe owns image geometry, never a verdict about current hazards.
use super::{Access, Resource};

pub(in crate::gpu::game) struct Accesses<'a> {
    pub(in crate::gpu::game) entries: Vec<Access>,
    pub(super) images: &'a [Access],
}

impl Accesses<'_> {
    pub(in crate::gpu::game) fn local(entries: Vec<Access>) -> Self {
        Self {
            entries,
            images: &[],
        }
    }
}

pub(in crate::gpu::game) struct ImageAccesses {
    entries: Vec<Access>,
}

impl ImageAccesses {
    /// Remove only image geometry from the mutable vector. Texel buffers still
    /// participate in byte-range canonicalization with each draw's other uses.
    pub(in crate::gpu::game) fn retain(accesses: &mut Vec<Access>) -> Self {
        let mut entries = std::mem::take(accesses);
        entries.retain(|access| {
            if matches!(access.resource, Resource::Image(..)) {
                true
            } else {
                accesses.push(*access);
                false
            }
        });
        entries.sort_unstable_by_key(|access| access.resource.key());
        entries.dedup_by(|next, previous| {
            if next.resource != previous.resource {
                return false;
            }
            previous.stage |= next.stage;
            previous.write |= next.write;
            true
        });
        Self { entries }
    }

    /// The borrow is tied to the recipe that passed resource validation. It
    /// supplies no hazard, publication, submission or completion authority.
    pub(in crate::gpu::game) fn alongside(&self, entries: Vec<Access>) -> Accesses<'_> {
        Accesses {
            entries,
            images: &self.entries,
        }
    }
}
