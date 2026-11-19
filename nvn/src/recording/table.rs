use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::record::{Body, CommandHandle, Error};

pub(super) const COPY_PAGE_SHIFT: u32 = 16;

#[derive(Default)]
pub struct Recordings {
    inner: Mutex<Inner>,
}

#[derive(Default)]
pub(super) struct Inner {
    next_id: u64,
    pub(super) slots: HashMap<u64, Slot>,
    pub(super) pages: HashMap<u64, Vec<u64>>,
}
pub(super) struct Slot {
    pub(super) block: Arc<super::blocks::Block>,
    hw_bytes: u64,
    pub(super) control: Option<u64>,
}
impl Recordings {
    pub fn new() -> Self {
        Self::default()
    }
    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("command registry poisoned")
    }
    pub(crate) fn publish_copy(
        &self,
        lo: u64,
        hi: u64,
        records: Vec<Body>,
        leases: crate::texture_lifetime::Leases,
        hw_bytes: u64,
    ) -> Result<CommandHandle, Error> {
        let block = Arc::new(super::blocks::Block::new(records, leases)?);
        let mut inner = self.lock();
        let id = inner.next_id.checked_add(1).ok_or(Error::Corrupt)?;
        inner.next_id = id;
        let control = (hi > lo).then_some(lo);
        if control.is_some() {
            inner
                .pages
                .entry(lo >> COPY_PAGE_SHIFT)
                .or_default()
                .push(id);
        }
        inner.slots.insert(
            id,
            Slot {
                block,
                hw_bytes,
                control,
            },
        );
        Ok(CommandHandle::new(id))
    }

    pub(crate) fn inline_body(
        &self,
        handle: CommandHandle,
    ) -> Result<(Arc<super::blocks::Block>, u64), Error> {
        if handle.value() == 0 {
            return Err(Error::NullHandle);
        }
        let inner = self.lock();
        let slot = inner.slots.get(&handle.value()).ok_or(Error::NotLive)?;
        Ok((slot.block.clone(), slot.hw_bytes))
    }
}
