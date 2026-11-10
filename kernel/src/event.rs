//! Events. Signalling wakes every synchronization waiter; each waiter rechecks.

use crate::handle::{EventEnd, Handle, HandleObject};
use crate::id::{EventId, KernelError, KernelResult};
use crate::step::Exec;
use crate::svc::{Registers, SvcHandled};

#[derive(Clone, Debug)]
pub(crate) struct EventRec {
    pub id: EventId,
    pub signaled: bool,
    pub refs: u32,
}

impl crate::Kernel {
    pub(crate) fn svc_event(
        &mut self,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        if imm == 0x45 {
            return self.create_event(regs);
        }
        let handle = Handle::from_raw(regs.x[0] as u32);
        let mut result = KernelResult::Ok.code();
        let event = self.event_for(imm, handle);
        match event {
            None => {
                let thread = imm == 0x17 && self.thread_id(handle).is_some();
                result = if thread {
                    KernelResult::BadState.code()
                } else {
                    KernelResult::BadHandle.code()
                };
            }
            Some(id) => {
                let signaled = self.event_mut(id).is_some_and(|event| event.signaled);
                if imm == 0x11 {
                    if let Some(event) = self.event_mut(id) {
                        event.signaled = true;
                    }
                    self.wake_sync_waiters()?;
                } else if imm == 0x17 && !signaled {
                    result = KernelResult::BadState.code();
                } else if let Some(event) = self.event_mut(id) {
                    event.signaled = false;
                }
            }
        }
        regs.x[0] = u64::from(result);
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn create_event(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let id = self.alloc_event(2)?;
        let writable = self.handles.insert(HandleObject::Event {
            id,
            end: EventEnd::Writable,
        })?;
        let readable = self.handles.insert(HandleObject::Event {
            id,
            end: EventEnd::Readable,
        })?;
        regs.x[0] = 0;
        regs.x[1] = u64::from(writable.raw());
        regs.x[2] = u64::from(readable.raw());
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    /// A readable event that is already signaled. IPC replies hand this to the guest.
    pub fn signaled_readable(&mut self) -> Result<u32, KernelError> {
        self.readable_event(true)
    }

    /// A readable event. `signaled` is clear for an event the guest treats as a fault
    /// when `TryWait` succeeds, such as the GPU-error event.
    pub fn readable_event(&mut self, signaled: bool) -> Result<u32, KernelError> {
        let id = self.alloc_event(1)?;
        if signaled {
            if let Some(event) = self.event_mut(id) {
                event.signaled = true;
            }
        }
        let handle = self.handles.insert(HandleObject::Event {
            id,
            end: EventEnd::Readable,
        })?;
        Ok(handle.raw())
    }

    /// Give the guest a distinct readable reference; the service retains its
    /// own handle until its event producer has joined.
    pub fn copy_readable_event(&mut self, id: EventId) -> Result<u32, KernelError> {
        let event = self
            .event_mut(id)
            .ok_or(KernelError::Guest(KernelResult::BadHandle))?;
        let refs = event
            .refs
            .checked_add(1)
            .ok_or(KernelError::Guest(KernelResult::OutOfResource))?;
        let handle = self.handles.insert(HandleObject::Event {
            id,
            end: EventEnd::Readable,
        })?;
        self.event_mut(id)
            .expect("event retained during handle insertion")
            .refs = refs;
        Ok(handle.raw())
    }

    /// Wake guest waiters when a real host producer completes work.
    pub fn signal_event(&mut self, id: EventId) -> Result<(), KernelError> {
        self.event_mut(id)
            .ok_or(KernelError::Guest(KernelResult::BadHandle))?
            .signaled = true;
        self.wake_sync_waiters()
    }

    pub(crate) fn alloc_event(&mut self, refs: u32) -> Result<EventId, KernelError> {
        let id = EventId::from_raw(self.next_event);
        self.next_event += 1;
        self.events.push(EventRec {
            id,
            signaled: false,
            refs,
        });
        Ok(id)
    }

    fn event_for(&self, imm: u32, handle: Handle) -> Option<EventId> {
        let object = self.handles.find(handle).copied()?;
        match (imm, object) {
            (
                0x11,
                HandleObject::Event {
                    id,
                    end: EventEnd::Writable,
                },
            ) => Some(id),
            (
                0x17,
                HandleObject::Event {
                    id,
                    end: EventEnd::Readable,
                },
            ) => Some(id),
            (0x12, HandleObject::Event { id, .. }) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn event_mut(&mut self, id: EventId) -> Option<&mut EventRec> {
        self.events.iter_mut().find(|event| event.id == id)
    }

    pub(crate) fn event_signaled(&self, id: EventId) -> bool {
        self.events
            .iter()
            .any(|event| event.id == id && event.signaled)
    }

    pub(crate) fn decref_event(&mut self, id: EventId) {
        let Some(event) = self.events.iter_mut().find(|event| event.id == id) else {
            return;
        };
        event.refs = event.refs.saturating_sub(1);
        if event.refs == 0 {
            self.events.retain(|event| event.id != id);
        }
    }

    pub(crate) fn wake_sync_waiters(&mut self) -> Result<(), KernelError> {
        let ids: Vec<_> = self
            .threads
            .threads
            .iter()
            .filter(|thread| {
                thread.phase == crate::phase::Phase::Blocked
                    && thread.wait.kind == crate::id::WaitKind::Sync
            })
            .map(|thread| thread.id)
            .collect();
        for id in ids {
            self.wake(id, u32::MAX)?;
        }
        Ok(())
    }
}
