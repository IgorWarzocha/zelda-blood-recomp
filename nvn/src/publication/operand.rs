//! A physical ordinary command owns this placement until its last consumer.
use super::{
    Slot, Store,
    words::{Form, Shadow},
};
use crate::{Error, PhysicalSlice, context::Context, operands::Contents, upload_arena::Mapped};
use std::sync::{Arc, Weak};

pub(crate) struct ResidentImage(Backing);

enum Backing {
    Arena(PhysicalSlice),
    Pooled(Option<Slot>, Weak<Store>),
}

impl ResidentImage {
    pub(crate) fn place(
        store: &Arc<Store>,
        ctx: &Arc<Context>,
        contents: &Arc<Contents>,
        fallback: impl FnOnce() -> Result<PhysicalSlice, Error>,
    ) -> Result<Self, Error> {
        let Some(mut slot) = store.acquire(ctx, contents.bytes, Form::Operands)? else {
            let slice = fallback()?;
            store.unretained(contents.bytes as u64, contents.bytes as u64);
            return Ok(Self(Backing::Arena(slice)));
        };
        let Shadow::Operands(previous) = &mut slot.shadow else {
            unreachable!("stage operand recycler slot")
        };
        let address = slot.buffer.address;
        let mut written = 0;
        Mapped::exclusive(&slot.buffer, |bytes| {
            contents.publish(address, previous.as_deref(), |at, data| {
                bytes[at..at + data.len()].copy_from_slice(data);
                written += data.len() as u64;
                Ok(())
            })
        })??;
        *previous = Some(contents.clone());
        slot.len = contents.bytes;
        slot.counts.write(written);
        store.published();
        Ok(Self(Backing::Pooled(Some(slot), Arc::downgrade(store))))
    }

    pub(crate) fn slice(&self) -> PhysicalSlice {
        match &self.0 {
            Backing::Arena(slice) => slice.clone(),
            Backing::Pooled(slot, _) => slot.as_ref().unwrap().slice(),
        }
    }
}

impl Drop for ResidentImage {
    fn drop(&mut self) {
        if let Backing::Pooled(slot, store) = &mut self.0
            && let Some(store) = store.upgrade()
            && let Some(slot) = slot.take()
        {
            store.retire(slot);
        }
    }
}
