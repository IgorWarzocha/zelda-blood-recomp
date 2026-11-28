//! Handle table. Slots start at 1. A handle is `0x1000 + slot`, matching `h_new`.

use crate::entry::Exec;
use crate::id::{
    EventId, Fault, HANDLE_CAP, KernelError, KernelResult, SessionId, ThreadId, TransferMemoryId,
};
use crate::svc::{Registers, SvcHandled};

/// A table entry or Horizon's current-thread/current-process pseudo-handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle(u32);

impl Handle {
    pub const CURRENT_THREAD: Self = Self(0xFFFF_8000);
    pub const CURRENT_PROCESS: Self = Self(0xFFFF_8001);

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

// CloseHandle effects follow the retained object, not the reused slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpcClosed {
    Session(crate::id::SessionId),
    Transfer(crate::id::TransferMemoryId),
}

impl crate::Kernel {
    pub fn close_handle(&mut self, handle: Handle) -> u32 {
        let Some(object) = self.handles.take(handle) else {
            return KernelResult::BadHandle.code();
        };
        match object {
            HandleObject::Thread(id) => {
                if let Some(thread) = self.threads.get_mut(id) {
                    thread.closed = true;
                }
                self.reap(id);
            }
            HandleObject::Event { id, .. } => self.decref_event(id),
            HandleObject::Session(id) => self.ipc_closed.push(IpcClosed::Session(id)),
            HandleObject::TransferMemory(id) => self.ipc_closed.push(IpcClosed::Transfer(id)),
        }
        KernelResult::Ok.code()
    }

    pub fn take_ipc_closed(&mut self) -> Vec<IpcClosed> {
        std::mem::take(&mut self.ipc_closed)
    }

    pub(crate) fn svc_close(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let result = self.close_handle(Handle::from_raw(regs.x[0] as u32));
        regs.x[0] = u64::from(result);
        Ok(Exec::Done(SvcHandled::Kernel))
    }
}
