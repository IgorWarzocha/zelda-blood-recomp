//! `CloseHandle`. An event drops with its last end. A thread object drops once it has also exited.

use crate::handle::{Handle, HandleObject};
use crate::id::{KernelError, KernelResult, ThreadId};
use crate::step::Exec;
use crate::svc::{Registers, SvcHandled};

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

    pub(crate) fn reap(&mut self, id: ThreadId) {
        let remove = self
            .threads
            .get(id)
            .is_some_and(|thread| thread.exited && thread.closed);
        if remove {
            self.timers.cancel(id);
            self.cores.dequeue(id);
            self.progress.remove(id);
            self.threads.remove(id);
        }
    }

    pub(crate) fn svc_close(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let result = self.close_handle(Handle::from_raw(regs.x[0] as u32));
        regs.x[0] = u64::from(result);
        Ok(Exec::Done(SvcHandled::Kernel))
    }
}
