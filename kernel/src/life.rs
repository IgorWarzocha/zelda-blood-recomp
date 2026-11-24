//! Creating, starting, sleeping, and exiting guest threads.
//!
//! No host thread is spawned. `StartThread` marks the thread ready; `settle` admits it
//! onto a core. `ExitThread` releases the core and wakes synchronization waiters.

use crate::handle::Handle;
use crate::id::{
    AffinityMask, CoreId, CreateCore, Fault, KernelError, KernelResult, Priority, ThreadId,
};
use crate::phase::{After, Finish, Phase};
use crate::spawn::NewThread;
use crate::step::Exec;
use crate::svc::{Registers, SvcHandled};
use crate::thread::{MAIN_STACK_BYTES, SchedState};

impl crate::Kernel {
    pub fn spawn_main(
        &mut self,
        region_base: u64,
        region_size: u64,
    ) -> Result<ThreadId, KernelError> {
        if self.threads.main.is_some() {
            return Err(KernelError::Fatal(Fault::MainExists));
        }
        if region_size < MAIN_STACK_BYTES {
            return Err(KernelError::Fatal(Fault::MainStack));
        }
        let base = region_base + region_size - MAIN_STACK_BYTES;
        self.threads.main_stack = Some(crate::thread::GuestSpan {
            base,
            size: MAIN_STACK_BYTES,
        });
        let id = self.insert_thread(NewThread {
            entry: 0,
            arg: 0,
            stack_top: base + MAIN_STACK_BYTES,
            priority: Priority::MAIN,
            ideal: i32::from(CoreId::MAIN.index()),
            // Horizon starts the main thread on its ideal core alone.
            affinity: AffinityMask::single(CoreId::MAIN),
            started: true,
            is_main: true,
        })?;
        self.threads.main = Some(id);
        if !self.core_take(id)? {
            return Err(KernelError::Fatal(Fault::EmptyCoreMask));
        }
        Ok(id)
    }

    pub(crate) fn svc_life(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match imm {
            0x08 => self.svc_create(regs),
            0x09 => self.svc_start(regs),
            0x0A => self.svc_exit(id),
            _ => self.svc_sleep(id, regs),
        }
    }

    fn svc_create(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let priority = regs.x[4] as u32 as i32;
        let core = regs.x[5] as u32 as i32;
        let Some(priority) = Priority::new(priority as u8) else {
            regs.x[0] = u64::from(KernelResult::BadState.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        if regs.x[1] == 0 || regs.x[3] == 0 {
            regs.x[0] = u64::from(KernelResult::BadState.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        let Some(core) = CreateCore::from_create_arg(core) else {
            regs.x[0] = u64::from(KernelResult::BadState.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        let id = self.insert_thread(NewThread {
            entry: regs.x[1],
            arg: regs.x[2],
            stack_top: regs.x[3] & !15,
            priority,
            ideal: i32::from(core.initial_ideal().index()),
            affinity: core.initial_affinity(),
            started: false,
            is_main: false,
        })?;
        let handle = self.thread(id)?.handle.raw();
        regs.x[0] = 0;
        regs.x[1] = u64::from(handle);
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn svc_start(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let Some(id) = self.thread_id(Handle::from_raw(regs.x[0] as u32)) else {
            regs.x[0] = u64::from(KernelResult::BadHandle.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        {
            let thread = self.thread_mut(id)?;
            thread.started = true;
            if thread.phase == Phase::Created {
                thread.phase = Phase::NeedsCore;
            }
        }
        self.refresh_progress(id);
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn svc_exit(&mut self, id: ThreadId) -> Result<Exec, KernelError> {
        if self.thread(id)?.fiber.is_some() {
            self.thread_mut(id)?.exit_pending = true;
            let ctx = self.thread(id)?.ctx;
            let _ = self.switch_fiber(id, 0, ctx)?;
            return Ok(Exec::Stop(crate::step::Stop::Thread));
        }
        self.thread_finish(id)?;
        Ok(Exec::Stop(crate::step::Stop::Thread))
    }

    fn svc_sleep(&mut self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let ns = regs.x[0] as i64;
        if ns > 0 {
            self.core_put(id)?;
            let until = self.now_ns.saturating_add(ns as u64);
            let thread = self.thread_mut(id)?;
            thread.phase = Phase::Sleeping;
            thread.sched = SchedState::Sleep;
            thread.sleep_until = until;
            thread.after = After::Finish(Finish::empty());
            self.timers.arm(id, crate::timers::Kind::Sleep, Some(until));
            self.refresh_progress(id);
            if platform::frame_trace::selected_guest_active(id.raw()) {
                platform::frame_trace::guest_event(
                    "guest_sleep_admit",
                    id.raw(),
                    format_args!("deadline={until} kernel_ns={}", self.now_ns),
                );
            }
            return Ok(Exec::Parked);
        }
        if self.should_yield(id)? {
            self.core_put(id)?;
            if !self.core_take(id)? {
                self.thread_mut(id)?.after = After::Finish(Finish::empty());
                return Ok(Exec::Parked);
            }
        }
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn should_yield(&self, id: ThreadId) -> Result<bool, KernelError> {
        let Some(core) = self.thread(id)?.current_core else {
            return Ok(false);
        };
        let waiters = self.cores.eligible(core);
        if waiters.is_empty() {
            return Ok(false);
        }
        let priorities = self.priorities(std::iter::once(id).chain(waiters.iter().copied()))?;
        let mine = priorities.get(id)?;
        for &waiter in waiters {
            if priorities.get(waiter)? <= mine {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn wake_sleeps(&mut self) -> Result<(), KernelError> {
        for (id, deadline) in self
            .timers
            .take_due(crate::timers::Kind::Sleep, self.now_ns)
        {
            let due = self.threads.get_mut(id).is_some_and(|thread| {
                if thread.phase == Phase::Sleeping && thread.sleep_until == deadline {
                    thread.phase = Phase::NeedsCore;
                    true
                } else {
                    false
                }
            });
            if due {
                if platform::frame_trace::selected_guest_active(id.raw()) {
                    platform::frame_trace::guest_event(
                        "guest_sleep_wake",
                        id.raw(),
                        format_args!("deadline={deadline} kernel_ns={}", self.now_ns),
                    );
                }
                self.native_wake(id);
            }
            self.refresh_progress(id);
        }
        Ok(())
    }

    pub(crate) fn thread_finish(&mut self, id: ThreadId) -> Result<(), KernelError> {
        self.clear_wait_membership(id)?;
        self.timers.cancel(id);
        self.native_wake(id);
        self.cores.dequeue(id);
        self.core_put(id)?;
        if let Ok(thread) = self.thread_mut(id) {
            thread.phase = Phase::Exited;
            thread.sched = SchedState::Off;
            thread.exited = true;
            if thread.in_svc {
                thread.prefix.host_depth = thread.prefix.host_depth.saturating_sub(1);
                thread.in_svc = false;
            }
        }
        self.progress.remove(id);
        self.wake_sync_object(crate::HandleObject::Thread(id))?;
        self.reap(id);
        Ok(())
    }
}
