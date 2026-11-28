//! The immutable admitted book owns local reuse. Its last reader revokes only
//! that local eligibility; it never renews an original registration generation.
use super::super::{Book, GenerationStamp};
use super::*;

pub(in crate::graphics) struct Scope {
    book: Arc<Book>,
    mapping: GenerationStamp,
    index: Arc<Index>,
}

impl Scope {
    pub(in crate::graphics::guest_memory) fn new(
        book: Arc<Book>,
        mapping: GenerationStamp,
    ) -> Self {
        Self {
            book,
            mapping,
            index: Arc::default(),
        }
    }

    pub(in crate::graphics::guest_memory) fn same_mapping(
        &self,
        mapping: &GenerationStamp,
    ) -> bool {
        self.mapping.number == mapping.number && Weak::ptr_eq(&self.mapping.index, &mapping.index)
    }

    fn key(&self) -> usize {
        self as *const Self as usize
    }

    pub(super) fn qualifies(&self, qualifications: &[Qualification]) -> bool {
        qualifications
            .iter()
            .all(|proof| proof.current(&self.book, &self.mapping))
    }

    pub(in crate::graphics) fn qualifies_witnesses(&self, witnesses: &[DescriptorWitness]) -> bool {
        witnesses
            .iter()
            .all(|witness| witness.current(&self.book, &self.mapping))
    }

    pub(super) fn admit<T: Send + 'static>(
        &self,
        slot: &Arc<Slot<T>>,
        state: &mut Stored<T>,
    ) -> bool {
        let key = self.key();
        if state.scopes.iter().any(|(at, _)| *at == key) {
            return true;
        }
        if !self.qualifies(&slot.qualifications) {
            return false;
        }
        let id = Arc::as_ptr(slot) as usize;
        let subscriber = Arc::downgrade(&(slot.clone() as Arc<dyn Revoke>));
        let mut index = self.index.0.lock().unwrap();
        let Some(entries) = index.as_mut() else {
            return false;
        };
        entries.insert(id, subscriber);
        let capacity = state.scopes.capacity();
        state.scopes.push((
            key,
            Subscription {
                index: Arc::downgrade(&self.index),
                id,
            },
        ));
        if state.scopes.capacity() != capacity {
            slot.publish_metadata(state);
        }
        true
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.index.retire(Some(self.key()));
    }
}
