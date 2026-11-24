use crate::TextureView;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Deref,
    sync::{Arc, Weak},
};

type Slots = [Option<TextureView>];

/// Ordered, immutable attachment slots, including unbound slots.
#[derive(Clone)]
pub struct ColorTargets {
    slots: Arc<Slots>,
    key: u64,
}

impl ColorTargets {
    pub fn new(slots: Vec<Option<TextureView>>) -> Self {
        let mut hash = DefaultHasher::new();
        slots.len().hash(&mut hash);
        for slot in &slots {
            slot.as_ref()
                .map(|view| Arc::as_ptr(&view.0))
                .hash(&mut hash);
        }
        Self {
            slots: slots.into(),
            key: hash.finish(),
        }
    }

    /// A lookup nomination only: distinct slot owners can share this key.
    pub(crate) fn key(&self) -> u64 {
        self.key
    }

    pub(crate) fn same_slots_by(
        &self,
        other: &Self,
        mut same: impl FnMut(&Option<TextureView>, &Option<TextureView>) -> bool,
    ) -> bool {
        Arc::ptr_eq(&self.slots, &other.slots)
            || (self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| same(a, b)))
    }

    pub(crate) fn downgrade(&self) -> WeakColorTargets {
        WeakColorTargets(Arc::downgrade(&self.slots))
    }
}

impl Deref for ColorTargets {
    type Target = Slots;

    fn deref(&self) -> &Self::Target {
        &self.slots
    }
}

pub(crate) struct WeakColorTargets(Weak<Slots>);

impl WeakColorTargets {
    pub(crate) fn is_owner_of(&self, live: &ColorTargets) -> bool {
        // The weak reference reserves allocation identity but owns no views.
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(&live.slots))
    }
}
