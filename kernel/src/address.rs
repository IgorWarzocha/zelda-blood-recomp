//! Address-arbiter SVCs. Type 3 compares a 64-bit word; the others compare a signed 32-bit word.

/// WaitForAddress type argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AddressWait {
    IfLessThan = 0,
    IfLessThanDecrement = 1,
    IfEqual = 2,
    IfEqual64 = 3,
}

/// SignalToAddress type argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AddressSignal {
    Wake = 0,
    IncrementIfEqual = 1,
    ModifyByWaiters = 2,
}

use crate::entry::Exec;
use crate::id::WaitKind;
use crate::id::{KernelError, KernelResult, ThreadId};
use crate::svc::{Registers, SvcHandled};
use crate::wait::WaitStart;

impl crate::Kernel {
    pub(crate) fn svc_address(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        if imm == 0x34 {
            self.wait_address(id, regs)
        } else {
            self.signal_address(regs)
        }
    }

    fn wait_address(&mut self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let addr = regs.x[0];
        let kind = regs.x[1] as i32;
        let value = regs.x[2] as i32;
        let _trace = platform::frame_trace::Span::begin(
            "address_compare",
            format_args!(
                "guest={} address={addr} kind={kind} value={} timeout={} pc={} lr={}",
                id.raw(),
                regs.x[2],
                regs.x[3] as i64,
                regs.pc,
                regs.x[30]
            ),
        );
        if addr & (if kind == 3 { 7 } else { 3 }) != 0 {
            regs.x[0] = u64::from(KernelResult::InvalidAddress.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        if !(0..=3).contains(&kind) {
            regs.x[0] = u64::from(KernelResult::InvalidEnum.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        if kind == 3 && (addr > u64::MAX - 8 || !self.words.readable(addr, 8)?) {
            regs.x[0] = u64::from(KernelResult::InvalidStateMem.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        if !self.address_matches(addr, kind, value, regs.x[2])? {
            regs.x[0] = u64::from(KernelResult::BadState.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        let wait = &mut self.thread_mut(id)?.wait;
        wait.address = addr;
        wait.object = addr;
        match self.begin_wait(id, WaitKind::Address, regs.x[3] as i64)? {
            WaitStart::TimedOut => {
                regs.x[0] = u64::from(KernelResult::Timeout.code());
                Ok(Exec::Done(SvcHandled::Kernel))
            }
            WaitStart::Parked => Ok(Exec::Parked),
        }
    }

    fn address_matches(
        &mut self,
        addr: u64,
        kind: i32,
        value: i32,
        raw: u64,
    ) -> Result<bool, KernelError> {
        if kind == 3 {
            return Ok(self.words.read_u64(addr)? == raw);
        }
        let mut word = self.words.read_u32(addr)?;
        let mut ok = if kind == 2 {
            word as i32 == value
        } else {
            (word as i32) < value
        };
        if ok && kind == 1 {
            loop {
                let next = word.wrapping_sub(1);
                if self.words.cas_u32(addr, &mut word, next)? {
                    break;
                }
                if (word as i32) >= value {
                    ok = false;
                    break;
                }
            }
        }
        Ok(ok)
    }

    fn signal_address(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let addr = regs.x[0];
        let kind = regs.x[1] as i32;
        let value = regs.x[2] as i32;
        let count = regs.x[3] as i32;
        if !(0..=2).contains(&kind) {
            regs.x[0] = u64::from(KernelResult::InvalidEnum.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        let waiting = self.address_waiters.len(addr);
        let mut failed = false;
        let next = (kind != 0).then(|| signal_value(kind, value, count, waiting));
        if let Some(next) = next {
            let mut expected = value as u32;
            failed = !self.words.cas_u32(addr, &mut expected, next as u32)?;
        }
        if !failed && waiting != 0 {
            if waiting == 1 {
                // No priority comparison or sorted allocation can affect a
                // single candidate, even for a broadcast count.
                let id = self
                    .address_waiters
                    .ids(addr)
                    .next()
                    .expect("one address waiter");
                self.signal_address_waiter(id, regs, next)?;
            } else if count == 1 {
                if let Some(id) = self.best_of(self.address_waiters.ids(addr))? {
                    self.signal_address_waiter(id, regs, next)?;
                }
            } else {
                let candidates = self.ordered_waiters(self.address_waiters.ids(addr), waiting)?;
                let limit = if count <= 0 { waiting } else { count as usize };
                for (_, _, id) in candidates.into_iter().take(limit) {
                    self.signal_address_waiter(id, regs, next)?;
                }
            }
        }
        platform::frame_trace::event(
            "address_signal_result",
            format_args!(
                "actor={:?} address={addr} kind={kind} value={value} count={count} waiting={waiting} compare_failed={failed} pc={} lr={}",
                self.acting.map(ThreadId::raw),
                regs.pc,
                regs.x[30]
            ),
        );
        regs.x[0] = if failed {
            u64::from(KernelResult::BadState.code())
        } else {
            0
        };
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn signal_address_waiter(
        &mut self,
        id: ThreadId,
        regs: &Registers,
        stored: Option<i32>,
    ) -> Result<(), KernelError> {
        let actor = self
            .acting
            .filter(|actor| platform::frame_trace::selected_guest_active(actor.raw()));
        let Some(actor) = actor else {
            return self.wake(id, 0);
        };
        let seq = self.thread(id)?.wait.seq;
        self.wake(id, 0)?;
        platform::frame_trace::guest_event(
            "address_signal_wake",
            actor.raw(),
            format_args!(
                "waiter={} address={} seq={seq} kind={} value={} count={} stored={stored:?} pc={} lr={}",
                id.raw(),
                regs.x[0],
                regs.x[1] as i32,
                regs.x[2] as i32,
                regs.x[3] as i32,
                regs.pc,
                regs.x[30],
            ),
        );
        Ok(())
    }
}

fn signal_value(kind: i32, value: i32, count: i32, waiting: usize) -> i32 {
    if kind != 2 {
        return value.wrapping_add(1);
    }
    if count <= 0 {
        return if waiting > 0 {
            value.wrapping_sub(1)
        } else {
            value.wrapping_add(1)
        };
    }
    if waiting == 0 {
        value.wrapping_add(1)
    } else if waiting <= count as usize {
        value.wrapping_sub(1)
    } else {
        value
    }
}
