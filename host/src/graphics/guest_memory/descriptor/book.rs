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

pub(in crate::graphics) const TEXTURE_CLASS_COUNT: usize = 12;
pub(in crate::graphics) const SLOT_BUCKET_COUNT: usize = 64;

pub(super) fn slot_bucket(offset: u64) -> usize {
    ((offset / 32) as usize) & (SLOT_BUCKET_COUNT - 1)
}

pub(super) struct Backing {
    pub(super) all: Generation,
    pub(super) classes: Box<[Generation; TEXTURE_CLASS_COUNT]>,
    pub(super) buckets: Box<[Generation; SLOT_BUCKET_COUNT]>,
}

impl Default for Backing {
    fn default() -> Self {
        Self {
            all: Generation::default(),
            classes: Box::new(std::array::from_fn(|_| Generation::default())),
            buckets: Box::new(std::array::from_fn(|_| Generation::default())),
        }
    }
}

impl Backing {
    pub(super) fn stamp(&self) -> BackingStamp {
        BackingStamp {
            all: self.all.stamp(),
            classes: Arc::new(std::array::from_fn(|i| self.classes[i].stamp())),
            buckets: Arc::new(std::array::from_fn(|i| self.buckets[i].stamp())),
        }
    }

    pub(super) fn advance(&mut self, number: u64, class_mask: u16, bucket: usize) {
        self.all.advance(number);
        let mut mask = class_mask;
        while mask != 0 {
            let class = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if class < TEXTURE_CLASS_COUNT {
                self.classes[class].advance(number);
            }
        }
        self.buckets[bucket].advance(number);
    }

    pub(super) fn advance_many(&mut self, number: u64, class_mask: u16, bucket_mask: u64) {
        self.all.advance(number);
        let mut mask = class_mask;
        while mask != 0 {
            let class = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if class < TEXTURE_CLASS_COUNT {
                self.classes[class].advance(number);
            }
        }
        let mut buckets = bucket_mask;
        while buckets != 0 {
            let bucket = buckets.trailing_zeros() as usize;
            buckets &= buckets - 1;
            self.buckets[bucket].advance(number);
        }
    }

    pub(super) fn refresh_stamp(
        &self,
        target: &mut BackingStamp,
        class_mask: u16,
        bucket: usize,
    ) {
        target.all = self.all.stamp();
        if class_mask != 0 {
            let classes = Arc::make_mut(&mut target.classes);
            let mut mask = class_mask;
            while mask != 0 {
                let class = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                if class < TEXTURE_CLASS_COUNT {
                    classes[class] = self.classes[class].stamp();
                }
            }
        }
        Arc::make_mut(&mut target.buckets)[bucket] = self.buckets[bucket].stamp();
    }

    pub(super) fn refresh_stamp_many(
        &self,
        target: &mut BackingStamp,
        class_mask: u16,
        bucket_mask: u64,
    ) {
        target.all = self.all.stamp();
        if class_mask != 0 {
            let classes = Arc::make_mut(&mut target.classes);
            let mut mask = class_mask;
            while mask != 0 {
                let class = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                if class < TEXTURE_CLASS_COUNT {
                    classes[class] = self.classes[class].stamp();
                }
            }
        }
        if bucket_mask != 0 {
            let buckets = Arc::make_mut(&mut target.buckets);
            let mut mask = bucket_mask;
            while mask != 0 {
                let bucket = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                buckets[bucket] = self.buckets[bucket].stamp();
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct BackingStamp {
    pub(super) all: GenerationStamp,
    pub(super) classes: Arc<[GenerationStamp; TEXTURE_CLASS_COUNT]>,
    pub(super) buckets: Arc<[GenerationStamp; SLOT_BUCKET_COUNT]>,
}

pub(in crate::graphics::guest_memory) struct Book {
    pub(super) slots: Slots,
    pub(super) physical: BTreeMap<u64, BackingStamp>,
    pub(super) virtual_slots: BackingStamp,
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

    pub(super) fn new(virtual_slots: BackingStamp) -> Self {
        Self {
            slots: Slots::default(),
            physical: BTreeMap::new(),
            virtual_slots,
            scope: Default::default(),
        }
    }
}
