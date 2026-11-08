//! The table of finished copies, addressed by [`CommandHandle`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::record::{Body, CommandHandle, Error};

pub(super) const COPY_PAGE_SHIFT: u32 = 16;

/// Live copies, zombies still queued for replay, and the submit counter.
pub struct Recordings {
    pub(super) submits: AtomicU64,
    pub(super) replayed: AtomicU64,
    pub(super) preparing: AtomicBool,
    inner: Mutex<Inner>,
}

pub(super) struct Inner {
    next_id: u64,
    pub(super) slots: HashMap<u64, Slot>,
    pub(super) pages: HashMap<u64, Vec<u64>>,
    pub(super) zombies: Vec<u64>,
}

pub(super) struct Slot {
    pub(super) records: Vec<Body>,
    pub(super) bytes: u64,
    pub(super) used_at: u64,
    /// 0 unknown, 1 no deferred operands, 2 some. Only asynchronous prepare sets 1 or 2.
    pub(super) deferred: u8,
    pub(super) live: bool,
    pub(super) lo: u64,
    pub(super) hi: u64,
}

pub(super) struct Snap {
    pub(super) records: Vec<Body>,
    pub(super) bytes: u64,
    pub(super) deferred: u8,
}

impl Recordings {
    pub fn new() -> Self {
        Self {
            submits: AtomicU64::new(0),
            replayed: AtomicU64::new(0),
            preparing: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                next_id: 1,
                slots: HashMap::new(),
                pages: HashMap::new(),
                zombies: Vec::new(),
            }),
        }
    }

    pub fn submit_count(&self) -> u64 {
        self.submits.load(Ordering::Relaxed)
    }

    /// Newest submit number the replay thread has finished.
    pub fn note_replayed(&self, submit: u64) {
        self.replayed.store(submit, Ordering::Relaxed)
    }

    pub(super) fn replayed(&self) -> u64 {
        self.replayed.load(Ordering::Relaxed)
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn handle_live(&self, handle: CommandHandle) -> bool {
        self.lock().is_live(handle)
    }

    /// Bytes from `Begin` through `End`, or 0 when the handle is not live.
    pub fn handle_bytes(&self, handle: CommandHandle) -> u64 {
        self.lock()
            .slots
            .get(&handle.value())
            .filter(|slot| slot.live)
            .map(|slot| slot.bytes)
            .unwrap_or(0)
    }

    /// Records of a live copy, a zombie, or a private replay copy.
    pub fn recording(&self, handle: CommandHandle) -> Result<Vec<Body>, Error> {
        self.lock()
            .slots
            .get(&handle.value())
            .map(|slot| slot.records.clone())
            .ok_or(Error::NotLive)
    }

    pub(crate) fn publish_copy(
        &self,
        lo: u64,
        hi: u64,
        records: Vec<Body>,
        bytes: u64,
    ) -> Result<CommandHandle, Error> {
        validate(&records)?;
        let mut inner = self.lock();
        let id = inner.alloc_id();
        let page = lo >> COPY_PAGE_SHIFT;
        inner.pages.entry(page).or_default().push(id);
        inner.slots.insert(
            id,
            Slot {
                records,
                bytes,
                used_at: 0,
                deferred: 0,
                live: true,
                lo,
                hi,
            },
        );
        Ok(CommandHandle::new(id))
    }

    /// Body of a live copy, without `Begin` and `End`. An empty recording is
    /// still marked used by the current submit number.
    pub(crate) fn inline_body(&self, handle: CommandHandle) -> Result<Vec<Body>, Error> {
        if handle.value() == 0 {
            return Err(Error::NullHandle);
        }
        let now = self.submits.load(Ordering::Relaxed);
        let mut inner = self.lock();
        let slot = inner.live_mut(handle)?;
        slot.used_at = now;
        if slot.bytes <= 16 {
            return Ok(Vec::new());
        }
        Ok(strip_ends(&slot.records))
    }

    pub(super) fn clone_records(&self, handle: CommandHandle) -> Result<Vec<Body>, Error> {
        self.lock()
            .slots
            .get(&handle.value())
            .map(|slot| slot.records.clone())
            .ok_or(Error::NotLive)
    }

    pub(super) fn write_records(
        &self,
        handle: CommandHandle,
        records: Vec<Body>,
    ) -> Result<(), Error> {
        let mut inner = self.lock();
        let slot = inner.slots.get_mut(&handle.value()).ok_or(Error::NotLive)?;
        slot.records = records;
        Ok(())
    }

    pub(super) fn set_deferred(&self, handle: CommandHandle, flag: u8) {
        if let Some(slot) = self.lock().slots.get_mut(&handle.value()) {
            slot.deferred = flag;
        }
    }

    #[cfg(test)]
    pub(super) fn testing_insert_before_end(
        &self,
        host: CommandHandle,
        body: Body,
    ) -> Result<(), Error> {
        let mut inner = self.lock();
        let slot = inner.slots.get_mut(&host.value()).ok_or(Error::NotLive)?;
        let Some(end) = slot.records.pop() else {
            return Err(Error::Corrupt);
        };
        if !matches!(end, Body::End) {
            slot.records.push(end);
            return Err(Error::Corrupt);
        }
        slot.bytes = slot.bytes.saturating_add(crate::record::encoded_len(&body));
        slot.records.push(body);
        slot.records.push(Body::End);
        Ok(())
    }
}

impl Default for Recordings {
    fn default() -> Self {
        Self::new()
    }
}

impl Inner {
    pub(super) fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    pub(super) fn is_live(&self, handle: CommandHandle) -> bool {
        self.slots
            .get(&handle.value())
            .is_some_and(|slot| slot.live)
    }

    pub(super) fn live_mut(&mut self, handle: CommandHandle) -> Result<&mut Slot, Error> {
        self.slots
            .get_mut(&handle.value())
            .filter(|slot| slot.live)
            .ok_or(Error::NotLive)
    }
}

fn strip_ends(records: &[Body]) -> Vec<Body> {
    if records.len() >= 2
        && matches!(records.first(), Some(Body::Begin))
        && matches!(records.last(), Some(Body::End))
    {
        records[1..records.len() - 1].to_vec()
    } else {
        records.to_vec()
    }
}

fn validate(records: &[Body]) -> Result<(), Error> {
    for (index, record) in records.iter().enumerate() {
        match record {
            Body::Jump(_) | Body::Call(_) => return Err(Error::Corrupt),
            Body::End if index + 1 != records.len() => return Err(Error::Corrupt),
            _ => {}
        }
    }
    match records.first() {
        Some(Body::Begin) if matches!(records.last(), Some(Body::End)) => Ok(()),
        _ => Err(Error::Corrupt),
    }
}
