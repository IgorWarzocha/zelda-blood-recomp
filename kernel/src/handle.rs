//! Handle table. Slots start at 1. A handle is `0x1000 + slot`, matching `h_new`.

use crate::id::{EventId, Fault, HANDLE_CAP, KernelError, SessionId, ThreadId, TransferMemoryId};

/// `KERN_H_CURRENT_THREAD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle(u32);

impl Handle {
    pub const CURRENT_THREAD: Self = Self(0xFFFF_8000);

    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Handle kinds. Session is 4 and transfer memory is 5, matching `host.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HandleKind {
    Free = 0,
    Thread = 1,
    EventReadable = 2,
    EventWritable = 3,
    Session = 4,
    TransferMemory = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventEnd {
    Readable,
    Writable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleObject {
    Thread(ThreadId),
    Event { id: EventId, end: EventEnd },
    Session(SessionId),
    TransferMemory(TransferMemoryId),
}

impl HandleObject {
    pub const fn kind(&self) -> HandleKind {
        match self {
            Self::Thread(_) => HandleKind::Thread,
            Self::Event {
                end: EventEnd::Readable,
                ..
            } => HandleKind::EventReadable,
            Self::Event {
                end: EventEnd::Writable,
                ..
            } => HandleKind::EventWritable,
            Self::Session(_) => HandleKind::Session,
            Self::TransferMemory(_) => HandleKind::TransferMemory,
        }
    }
}

/// Fixed handle table. Slot 0 is never issued.
#[derive(Clone, Debug)]
pub struct HandleTable {
    slots: Vec<Option<HandleObject>>,
}

impl HandleTable {
    pub fn new() -> Self {
        Self {
            slots: vec![None; HANDLE_CAP],
        }
    }

    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn get(&self, handle: Handle) -> Result<Option<&HandleObject>, KernelError> {
        Ok(self.find(handle))
    }

    pub fn insert(&mut self, object: HandleObject) -> Result<Handle, KernelError> {
        for index in 1..self.slots.len() {
            if self.slots[index].is_none() {
                self.slots[index] = Some(object);
                return Ok(Handle::from_raw(0x1000 + index as u32));
            }
        }
        Err(KernelError::Fatal(Fault::HandleTableFull))
    }

    pub(crate) fn find(&self, handle: Handle) -> Option<&HandleObject> {
        let index = handle.raw().wrapping_sub(0x1000) as usize;
        if index == 0 || index >= self.slots.len() {
            return None;
        }
        self.slots[index].as_ref()
    }

    pub(crate) fn take(&mut self, handle: Handle) -> Option<HandleObject> {
        let index = handle.raw().wrapping_sub(0x1000) as usize;
        if index == 0 || index >= self.slots.len() {
            return None;
        }
        self.slots[index].take()
    }
}

impl Default for HandleTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::SessionId;

    #[test]
    fn handles_start_at_slot_one() {
        let mut table = HandleTable::new();
        let first = table
            .insert(HandleObject::Session(SessionId::from_raw(1)))
            .unwrap();
        let second = table
            .insert(HandleObject::Session(SessionId::from_raw(2)))
            .unwrap();
        assert_eq!(first.raw(), 0x1001);
        assert_eq!(second.raw(), 0x1002);
        assert!(table.get(Handle::from_raw(0x1000)).unwrap().is_none());
        assert!(table.take(first).is_some());
        assert!(table.get(first).unwrap().is_none());
    }
}
