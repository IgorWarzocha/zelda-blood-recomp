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

use crate::id::WaitKind;
use crate::id::{KernelError, KernelResult, ThreadId};
use crate::step::Exec;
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
        self.thread_mut(id)?.wait.address = addr;
        self.thread_mut(id)?.wait.object = addr;
        match self.begin_wait(id, WaitKind::Address, regs.x[3] as i64)? {
            WaitStart::Ready(code) => {
                regs.x[0] = u64::from(code);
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
        if kind != 0 {
            let next = signal_value(kind, value, count, waiting);
            let mut expected = value as u32;
            failed = !self.words.cas_u32(addr, &mut expected, next as u32)?;
        }
        if !failed {
            if count == 1 {
                let mut best: Option<(u8, u64, ThreadId)> = None;
                for id in self.address_waiters.ids(addr) {
                    let thread = self.thread(id)?;
                    let candidate = (thread.priority.raw(), thread.wait.seq, id);
                    if best.is_none_or(|old| (candidate.0, candidate.1) < (old.0, old.1)) {
                        best = Some(candidate);
                    }
                }
                if let Some((_, _, id)) = best {
                    self.wake(id, 0)?;
                }
            } else {
                let mut candidates = Vec::with_capacity(waiting);
                for id in self.address_waiters.ids(addr) {
                    let thread = self.thread(id)?;
                    candidates.push((thread.priority.raw(), thread.wait.seq, id));
                }
                candidates.sort_unstable_by_key(|&(priority, seq, _)| (priority, seq));
                let limit = if count <= 0 { waiting } else { count as usize };
                for (_, _, id) in candidates.into_iter().take(limit) {
                    self.wake(id, 0)?;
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
}

fn signal_value(kind: i32, value: i32, count: i32, waiting: usize) -> i32 {
    if kind != 2 {
        return value + 1;
    }
    if count <= 0 {
        return if waiting > 0 { value - 1 } else { value + 1 };
    }
    if waiting == 0 {
        value + 1
    } else if waiting <= count as usize {
        value - 1
    } else {
        value
    }
}
