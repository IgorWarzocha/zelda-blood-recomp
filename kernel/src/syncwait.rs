//! `WaitSynchronization` and `CancelSynchronization`.
//!
//! Cancel is observed before the handle scan. A wake result other than timeout
//! scans again. Timeout zero does not release the core.
//!
//! Admission records the readable object. A signal walks that bucket and rechecks
//! the live handle, so a duplicate still matches and a recycled slot does not.

use crate::handle::{Handle, HandleObject};
use crate::id::WaitKind;
use crate::id::{KernelError, KernelResult, ThreadId};
use crate::phase::SyncWait;
use crate::step::Exec;
use crate::svc::{Registers, SvcHandled};
use crate::thread::WAIT_SYNC_MAX;
use crate::wait::WaitStart;

enum Signal {
    Yes,
    No,
    Bad,
}

impl crate::Kernel {
    /// Handles may be duplicated: compare the retained readable object, not
    /// the producer's handle. Unrelated events must not compete for cores.
    pub(crate) fn wake_sync_object(&mut self, object: HandleObject) -> Result<(), KernelError> {
        let Some(key) = crate::sync_queue::SyncObject::from_handle(object) else {
            return Ok(());
        };
        let mut ids: Vec<_> = self.sync_waiters.ids(key).collect();
        // Re-admission and bucket removal must not reorder competing core grants.
        ids.sort_unstable_by_key(|id| id.raw());
        for id in ids {
            if self.sync_targets(id, object)? {
                self.wake(id, u32::MAX)?;
            }
        }
        Ok(())
    }

    pub(crate) fn admit_sync(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let handles = self
            .thread(id)?
            .sync
            .as_ref()
            .map(|wait| wait.handles.clone())
            .unwrap_or_default();
        let mut objects = Vec::new();
        for raw in handles {
            if raw == Handle::CURRENT_THREAD.raw() {
                continue;
            }
            let Some(object) = self.handles.find(Handle::from_raw(raw)).copied() else {
                continue;
            };
            let Some(key) = crate::sync_queue::SyncObject::from_handle(object) else {
                continue;
            };
            if !objects.contains(&key) {
                objects.push(key);
            }
        }
        self.sync_waiters.insert(id, objects);
        Ok(())
    }

    fn sync_targets(&self, id: ThreadId, object: HandleObject) -> Result<bool, KernelError> {
        let handles = self
            .thread(id)?
            .sync
            .as_ref()
            .map(|wait| wait.handles.clone())
            .unwrap_or_default();
        Ok(handles
            .iter()
            .any(|&raw| self.handles.find(Handle::from_raw(raw)) == Some(&object)))
    }

    pub(crate) fn svc_wait(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        if imm == 0x19 {
            return self.cancel_sync(regs);
        }
        let count = regs.x[2] as i32;
        if count < 0 || count as usize > WAIT_SYNC_MAX || (count > 0 && regs.x[1] == 0) {
            regs.x[0] = u64::from(KernelResult::BadState.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        let handles = if count == 0 {
            Vec::new()
        } else {
            self.words.read_u32s(regs.x[1], count as usize)?
        };
        self.thread_mut(id)?.sync = Some(SyncWait {
            handles,
            timeout: regs.x[3] as i64,
            start: self.now_ns,
        });
        self.sync_continue(id, None, regs)
    }

    fn cancel_sync(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let Some(id) = self.thread_id(Handle::from_raw(regs.x[0] as u32)) else {
            regs.x[0] = u64::from(KernelResult::BadHandle.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        self.thread_mut(id)?.cancel_sync = true;
        if self.thread(id)?.phase == crate::phase::Phase::Blocked
            && self.thread(id)?.wait.kind == WaitKind::Sync
        {
            self.wake(id, u32::MAX)?;
        }
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    pub(crate) fn sync_continue(
        &mut self,
        id: ThreadId,
        resume: Option<u32>,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        if resume == Some(KernelResult::Timeout.code()) {
            return self.finish_sync(id, KernelResult::Timeout.code(), 0, regs);
        }
        for _ in 0..8 {
            if self.thread(id)?.cancel_sync {
                self.thread_mut(id)?.cancel_sync = false;
                return self.finish_sync(id, KernelResult::Cancelled.code(), 0, regs);
            }
            let sync = self.thread(id)?.sync.as_ref().map(|wait| SyncWait {
                handles: wait.handles.clone(),
                timeout: wait.timeout,
                start: wait.start,
            });
            let Some(sync) = sync else {
                return self.finish_sync(id, KernelResult::BadState.code(), 0, regs);
            };
            match self.scan(&sync.handles)? {
                Scan::Bad => return self.finish_sync(id, KernelResult::BadHandle.code(), 0, regs),
                Scan::Yes(index) => return self.finish_sync(id, 0, index as u64, regs),
                Scan::No => {}
            }
            let left = self.remaining(&sync)?;
            if let Some(0) = left {
                return self.finish_sync(id, KernelResult::Timeout.code(), 0, regs);
            }
            let ns = left.unwrap_or(sync.timeout);
            match self.begin_wait(id, WaitKind::Sync, ns)? {
                WaitStart::Ready(code) if code == KernelResult::Timeout.code() => {
                    return self.finish_sync(id, code, 0, regs);
                }
                WaitStart::Ready(_) => continue,
                WaitStart::Parked => return Ok(Exec::Parked),
            }
        }
        self.finish_sync(id, KernelResult::Timeout.code(), 0, regs)
    }

    fn remaining(&self, sync: &SyncWait) -> Result<Option<i64>, KernelError> {
        if sync.timeout <= 0 {
            return Ok(None);
        }
        let spent = self.now_ns.saturating_sub(sync.start);
        if spent >= sync.timeout as u64 {
            return Ok(Some(0));
        }
        Ok(Some((sync.timeout as u64 - spent) as i64))
    }

    fn scan(&self, handles: &[u32]) -> Result<Scan, KernelError> {
        for (index, handle) in handles.iter().copied().enumerate() {
            match self.signaled(handle)? {
                Signal::Bad => return Ok(Scan::Bad),
                Signal::Yes => return Ok(Scan::Yes(index)),
                Signal::No => {}
            }
        }
        Ok(Scan::No)
    }

    fn signaled(&self, handle: u32) -> Result<Signal, KernelError> {
        if handle == Handle::CURRENT_THREAD.raw() {
            return Ok(Signal::No);
        }
        let Some(object) = self.handles.find(Handle::from_raw(handle)).copied() else {
            return Ok(Signal::Bad);
        };
        match object {
            crate::handle::HandleObject::Thread(id) => {
                let exited = self.threads.get(id).is_some_and(|thread| thread.exited);
                Ok(if exited { Signal::Yes } else { Signal::No })
            }
            crate::handle::HandleObject::Event {
                id,
                end: crate::handle::EventEnd::Readable,
            } => Ok(if self.event_signaled(id) {
                Signal::Yes
            } else {
                Signal::No
            }),
            _ => Ok(Signal::Bad),
        }
    }

    fn finish_sync(
        &mut self,
        id: ThreadId,
        code: u32,
        index: u64,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        if let Ok(thread) = self.thread_mut(id) {
            thread.sync = None;
        }
        regs.x[0] = u64::from(code);
        regs.x[1] = index;
        Ok(Exec::Done(SvcHandled::Kernel))
    }
}

enum Scan {
    Yes(usize),
    No,
    Bad,
}
