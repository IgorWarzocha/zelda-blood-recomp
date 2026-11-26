//! Immutable shader inputs keep their address until actual values change.
//! Buffer ownership, including every native Span, excludes overwrite in flight.
use crate::{
    Error, PhysicalSlice, Preparation,
    allocation::Span,
};
use std::sync::Arc;
mod operand;
pub(crate) use operand::ResidentImage;
mod retirement;
mod storage;
mod words;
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
    pub fn retained(&self) -> bool {
        self.current.is_some()
    }

    /// Each original typed row supplies its complete words. The width proof
    /// comes from the type, not an extra traversal of the input.
    pub fn publish_rows<R, const WORDS: usize>(
        &mut self,
        device: &Preparation,
        rows: &[R],
        words: fn(&R) -> [u32; WORDS],
    ) -> Result<PhysicalSlice, Error> {
        let len = rows
            .len()
            .checked_mul(WORDS)
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Invalid("resident publication record size"))?;
        self.publish_input(
            device,
            len,
            words::Dense::new(len, rows.iter().flat_map(words))?,
        )
    }

    fn publish_input(
        &mut self,
        device: &Preparation,
        len: usize,
        input: impl words::Input,
    ) -> Result<PhysicalSlice, Error> {
        let store = &device.0.publications;
        if let Some(slot) = &self.current {
            if !Arc::ptr_eq(&slot.buffer.ctx, device.context()) {
                return Err(Error::WrongDevice);
            }
            // Exclusive storage can merge old and new words directly. Only
            // an in-flight slot needs a no-change decision before forking.
            if slot.len == len && Arc::strong_count(&slot.buffer) != 1 && input.same(&slot.shadow) {
                store.lent();
                return Ok(slot.slice());
            }
        }
        let mut slot = self.current.take();
        if slot.as_ref().is_some_and(|slot| {
            slot.buffer.size < len as u64
                || slot.shadow.form() != input.form()
                || Arc::strong_count(&slot.buffer) != 1
        }) {
            store.retire(slot.take().unwrap());
        }
        let mut slot = match slot {
            Some(slot) => slot,
            None => match store.acquire(device.context(), len, input.form())? {
                Some(slot) => slot,
                None => {
                    self.store = Arc::downgrade(store);
                    let span = device.0.shader_data.reserve(device.context(), len)?;
                    let mut writes = 0;
                    crate::program::shader_data::initialize(&span, |_, bytes| {
                        writes = input.initialize(bytes);
                        Ok(())
                    })?;
                    store.unretained(len as u64, writes);
                    return Ok(PhysicalSlice::private(span, false));
                }
            },
        };
        slot.update(len, input)?;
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

    fn update(&mut self, len: usize, input: impl words::Input) -> Result<(), Error> {
        let shadow = &mut self.shadow;
        let old_len = self.len;
        let changed = crate::upload_arena::Mapped::exclusive(&self.buffer, |bytes| {
            input.update(shadow, bytes, old_len)
        })?;
        self.len = len;
        self.counts.write(changed);
        Ok(())
    }
}
