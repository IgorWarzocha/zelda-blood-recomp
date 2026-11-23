//! Immutable shader inputs keep their address until actual values change.
//! Buffer ownership, including every native Span, excludes overwrite in flight.
use crate::{Error, PhysicalSlice, Preparation, allocation::Span};
use std::sync::Arc;
mod retirement;
mod storage;
pub use retirement::DormantInputs;
use storage::Slot;
pub(crate) use storage::{PhysicalCharge, Store};

#[derive(Default)]
pub struct DataPublication {
    current: Option<Slot>,
    store: std::sync::Weak<Store>,
}

impl Drop for DataPublication {
    fn drop(&mut self) {
        if let (Some(slot), Some(store)) = (self.current.take(), self.store.upgrade()) {
            store.retire(slot);
        }
    }
}

impl Preparation {
    pub fn nominate_dormant_inputs(&self, owner: &Arc<dyn DormantInputs>) -> bool {
        self.0.publications.nominate(owner)
    }
}

impl DataPublication {
    pub fn nominate_dormant_inputs(&self, owner: &Arc<dyn DormantInputs>) -> bool {
        self.store
            .upgrade()
            .is_some_and(|store| store.nominate(owner))
    }

    pub fn retained(&self) -> bool {
        self.current.is_some()
    }

    /// The caller already owns the exact unchanged input generation.
    pub fn lend(&self, device: &Preparation) -> Result<Option<PhysicalSlice>, Error> {
        let Some(slot) = &self.current else {
            return Ok(None);
        };
        if !Arc::ptr_eq(&slot.buffer.ctx, device.context()) {
            return Err(Error::WrongDevice);
        }
        device.0.publications.lent();
        Ok(Some(slot.slice()))
    }

    /// Offsets are ordered, disjoint 32-bit words. Omitted words are zero.
    /// A value change may fork the storage, never an outstanding consumer.
    pub fn publish(
        &mut self,
        device: &Preparation,
        len: usize,
        words: impl IntoIterator<Item = (u32, u32)>,
    ) -> Result<PhysicalSlice, Error> {
        if len == 0 || !len.is_multiple_of(4) || len > u32::MAX as usize {
            return Err(Error::Invalid("resident publication bounds"));
        }
        let mut next = Vec::new();
        let mut previous = None;
        for (offset, value) in words {
            if !offset.is_multiple_of(4)
                || u64::from(offset) + 4 > len as u64
                || previous.is_some_and(|at| at >= offset)
            {
                return Err(Error::Invalid("resident publication word order"));
            }
            previous = Some(offset);
            if value != 0 {
                next.push((offset, value));
            }
        }
        let store = &device.0.publications;
        if let Some(slot) = &self.current {
            if !Arc::ptr_eq(&slot.buffer.ctx, device.context()) {
                return Err(Error::WrongDevice);
            }
            if slot.len == len && slot.words == next {
                store.lent();
                return Ok(slot.slice());
            }
        }
        let mut slot = self.current.take();
        if slot.as_ref().is_some_and(|slot| {
            slot.buffer.size < len as u64 || Arc::strong_count(&slot.buffer) != 1
        }) {
            store.retire(slot.take().unwrap());
        }
        let mut slot = match slot {
            Some(slot) => slot,
            None => match store.acquire(device.context(), len)? {
                Some(slot) => slot,
                None => {
                    self.store = Arc::downgrade(store);
                    let writes = next.len() as u64 * 4;
                    let slice = device.prepare_shader_data(len, false, None, move |_, bytes| {
                        for (offset, word) in next {
                            let at = offset as usize;
                            bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
                        }
                        Ok(())
                    })?;
                    store.unretained(len as u64, writes);
                    return Ok(slice);
                }
            },
        };
        slot.update(len, next)?;
        let slice = slot.slice();
        self.current = Some(slot);
        self.store = Arc::downgrade(store);
        store.published();
        Ok(slice)
    }
}

impl Slot {
    fn slice(&self) -> PhysicalSlice {
        PhysicalSlice::private(
            Span {
                buffer: self.buffer.clone(),
                offset: 0,
                len: self.len as u64,
            },
            false,
        )
    }

    fn update(&mut self, len: usize, next: Vec<(u32, u32)>) -> Result<(), Error> {
        let changed = crate::upload_arena::Mapped::exclusive(&self.buffer, |bytes| {
            let mut previous = self.words.iter().copied().peekable();
            let mut current = next.iter().copied().peekable();
            let mut changed = 0;
            while previous.peek().is_some() || current.peek().is_some() {
                let before = previous.peek().copied();
                let after = current.peek().copied();
                let update = match (before, after) {
                    (Some((a, old)), Some((b, new))) if a == b => {
                        previous.next();
                        current.next();
                        (old != new).then_some((a, new))
                    }
                    (Some((a, _)), Some((b, _))) if a < b => {
                        previous.next();
                        Some((a, 0))
                    }
                    (Some((a, _)), None) => {
                        previous.next();
                        Some((a, 0))
                    }
                    (_, Some(value)) => {
                        current.next();
                        Some(value)
                    }
                    (None, None) => unreachable!(),
                };
                if let Some((offset, word)) = update {
                    let at = offset as usize;
                    bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
                    changed += 4;
                }
            }
            changed
        })?;
        self.len = len;
        self.words = next;
        self.counts.write(changed);
        Ok(())
    }
}
