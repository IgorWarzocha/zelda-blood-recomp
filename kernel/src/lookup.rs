//! Resolve a handle or thread id to the guest thread record.

use crate::handle::{Handle, HandleObject};
use crate::id::{Fault, KernelError, ThreadId};
use crate::thread::{GuestThread, ThreadStateQuery};

impl crate::Kernel {
    pub(crate) fn thread_id(&self, handle: Handle) -> Option<ThreadId> {
        if handle == Handle::CURRENT_THREAD {
            return self.acting.filter(|id| self.threads.get(*id).is_some());
        }
        match self.handles.find(handle).copied() {
            Some(HandleObject::Thread(id)) => Some(id),
            _ => None,
        }
    }

    pub fn thread(&self, id: ThreadId) -> Result<&GuestThread, KernelError> {
        self.threads
            .get(id)
            .ok_or(KernelError::Fatal(Fault::NoGuestThread))
    }

    pub(crate) fn thread_mut(&mut self, id: ThreadId) -> Result<&mut GuestThread, KernelError> {
        self.threads
            .get_mut(id)
            .ok_or(KernelError::Fatal(Fault::NoGuestThread))
    }

    pub fn thread_state(&self, handle: Handle) -> ThreadStateQuery {
        let Some(id) = self.thread_id(handle) else {
            return ThreadStateQuery::BadHandle;
        };
        match self.threads.get(id) {
            None => ThreadStateQuery::BadHandle,
            Some(thread) if thread.exited => ThreadStateQuery::Exited,
            Some(thread) => ThreadStateQuery::Waiting(thread.wait.kind),
        }
    }
}
