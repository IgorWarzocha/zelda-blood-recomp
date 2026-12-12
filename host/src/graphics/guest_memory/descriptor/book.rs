//! Physical descriptor slot table indexed by `(backing_pool_serial, offset)`.
use super::*;

const CHUNK_BYTES: u64 = 64 * 32;
pub(super) type Chunk = BTreeMap<Slot, Arc<RegisteredSlot>>;

#[derive(Clone, Default)]
pub(super) struct Slots(BTreeMap<Slot, Arc<Chunk>>);

impl Slots {
    fn chunk(slot: Slot) -> Slot {
        (slot.0, slot.1 / CHUNK_BYTES)
    }

    pub(super) fn get(&self, slot: &Slot) -> Option<&Arc<RegisteredSlot>> {
        self.0.get(&Self::chunk(*slot))?.get(slot)
    }

    pub(super) fn insert(
        &mut self,
        slot: Slot,
        value: Arc<RegisteredSlot>,
    ) -> Option<Arc<RegisteredSlot>> {
        Arc::make_mut(self.0.entry(Self::chunk(slot)).or_default()).insert(slot, value)
    }

    pub(super) fn remove(&mut self, slot: Slot) {
        let key = Self::chunk(slot);
        let Some(chunk) = self.0.get_mut(&key) else {
            return;
        };
        Arc::make_mut(chunk).remove(&slot);
        if chunk.is_empty() {
            self.0.remove(&key);
        }
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory) struct Book {
    pub(super) slots: Slots,
}
