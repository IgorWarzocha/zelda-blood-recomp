//! Immutable admitted descriptors share physical chunks. Registration revokes
//! the original slot proof before replacing its typed value in the live book.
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

    pub(super) fn contains_key(&self, slot: &Slot) -> bool {
        self.get(slot).is_some()
    }

    pub(super) fn insert(&mut self, slot: Slot, value: Arc<RegisteredSlot>) {
        Arc::make_mut(self.0.entry(Self::chunk(slot)).or_default()).insert(slot, value);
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

    pub(super) fn iter(&self) -> impl Iterator<Item = (&Slot, &Arc<RegisteredSlot>)> {
        self.0.values().flat_map(|chunk| chunk.iter())
    }

    pub(super) fn pages(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> impl Iterator<Item = (u64, u64, Arc<Chunk>)> {
        let end = offset + size;
        let first = (serial, offset / CHUNK_BYTES);
        let last = (serial, end.saturating_sub(1).max(offset) / CHUNK_BYTES);
        self.0
            .range(first..=last)
            .filter_map(move |(&(owner, page), slots)| {
                debug_assert_eq!(owner, serial);
                let begin = offset.max(page * CHUNK_BYTES);
                let limit = end.min((page + 1) * CHUNK_BYTES);
                (begin < limit).then(|| (begin, limit, slots.clone()))
            })
    }

    pub(super) fn range(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> impl Iterator<Item = (&Slot, &Arc<RegisteredSlot>)> {
        let end = offset + size;
        let first = (serial, offset / CHUNK_BYTES);
        let last = (serial, end / CHUNK_BYTES);
        self.0
            .range(first..=last)
            .flat_map(move |(_, chunk)| chunk.range((serial, offset)..(serial, end)))
    }
}

pub(in crate::graphics::guest_memory) struct Book {
    pub(super) slots: Slots,
    pub(super) physical: BTreeMap<u64, GenerationStamp>,
    pub(super) virtual_slots: GenerationStamp,
    scope: std::sync::Mutex<std::sync::Weak<cache::Scope>>,
}

impl Clone for Book {
    fn clone(&self) -> Self {
        Self {
            slots: self.slots.clone(),
            physical: self.physical.clone(),
            virtual_slots: self.virtual_slots.clone(),
            scope: Default::default(),
        }
    }
}

impl Book {
    pub(in crate::graphics::guest_memory) fn scope(
        self: &Arc<Self>,
        mapping: &GenerationStamp,
    ) -> Result<Arc<cache::Scope>, BootFault> {
        let mut owner = super::super::read_owner::lock(&self.scope, "descriptor_scope")?;
        if let Some(scope) = owner.upgrade().filter(|scope| scope.same_mapping(mapping)) {
            return Ok(scope);
        }
        let scope = Arc::new(cache::Scope::new(self.clone(), mapping.clone()));
        *owner = Arc::downgrade(&scope);
        Ok(scope)
    }

    pub(super) fn new(virtual_slots: GenerationStamp) -> Self {
        Self {
            slots: Slots::default(),
            physical: BTreeMap::new(),
            virtual_slots,
            scope: Default::default(),
        }
    }
}
