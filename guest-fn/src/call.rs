//! Direct and indirect calls, and tail branches.
//!
//! `BL`, `BLR`, `B`, and `BR` in `recomp/gen.py`.

use crate::{Gpr, GuestFn, RegisterFile};

/// Direct or indirect guest call. Both write x30 before entry.
#[derive(Clone, Copy, Debug)]
pub enum GuestCall<C> {
    /// `func(cpu)` after x30 = `link`. The target is in the same module.
    /// Does not write pc.
    Direct { func: GuestFn<C>, link: u64 },
    /// x30 = `link`, pc = `target`, then `dispatch`. External BL, and BLR.
    Indirect {
        target: u64,
        link: u64,
        dispatch: GuestFn<C>,
    },
}

/// Tail branch. Does not write x30.
#[derive(Clone, Copy, Debug)]
pub enum TailExit<C> {
    Direct(GuestFn<C>),
    /// pc = `target`, then `dispatch`.
    Indirect {
        target: u64,
        dispatch: GuestFn<C>,
    },
}

/// Enter a lifted call.
///
/// Writes x30, then calls the direct function or `dispatch`. Leaves x30, pc,
/// and the other registers as the callee returned them. The generator reloads
/// x0-x18 and x30 from the register file after an ordinary call. Does not
/// write SP, NZCV, or tpidr, and does not sync FPCR.
pub fn call_guest<C: RegisterFile>(cpu: &mut C, call: GuestCall<C>) {
    match call {
        GuestCall::Direct { func, link } => {
            *cpu.gpr(Gpr::X30) = link;
            func(std::ptr::from_mut(cpu));
        }
        GuestCall::Indirect {
            target,
            link,
            dispatch,
        } => {
            *cpu.gpr(Gpr::X30) = link;
            *cpu.pc() = target;
            dispatch(std::ptr::from_mut(cpu));
        }
    }
}

/// Enter a tail branch.
///
/// Does not write x30. An indirect exit writes pc, then calls `dispatch`.
/// Inlined so the guest call can stay in the caller's tail position.
/// Generated C puts `musttail` on the [`GuestFn`] signature itself. A
/// non-inlined helper cannot carry that attribute.
#[inline(always)]
pub fn tail_exit<C: RegisterFile>(cpu: &mut C, exit: TailExit<C>) {
    match exit {
        TailExit::Direct(func) => func(std::ptr::from_mut(cpu)),
        TailExit::Indirect { target, dispatch } => {
            *cpu.pc() = target;
            dispatch(std::ptr::from_mut(cpu));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regs::blank_cpu;

    extern "C" fn see_entry(cpu: *mut cpu::Cpu) {
        // SAFETY: `cpu` is the exclusive register file for this entry.
        unsafe {
            let cpu = &mut *cpu;
            cpu.x[0] = cpu.x[30];
            cpu.x[1] = cpu.pc;
            cpu.x[2] = 1;
            cpu.x[30] = 0xEE;
            cpu.pc = 0xEF;
        }
    }

    extern "C" fn see_tail(cpu: *mut cpu::Cpu) {
        // SAFETY: `cpu` is the exclusive register file for this entry.
        unsafe {
            let cpu = &mut *cpu;
            cpu.x[0] = cpu.x[30];
            cpu.x[1] = cpu.pc;
            cpu.x[2] = 2;
        }
    }

    #[test]
    fn direct_call_writes_the_link_and_leaves_the_callees_clobber() {
        let mut cpu = blank_cpu();
        cpu.pc = 0x10;
        cpu.sp = 0x20;
        cpu.nzcv = 0xF000_0000;
        cpu.tpidr = 0x30;
        cpu.x[19] = 0x40;
        call_guest(
            &mut cpu,
            GuestCall::Direct {
                func: see_entry,
                link: 0x1004,
            },
        );
        assert_eq!(cpu.x[0], 0x1004);
        assert_eq!(cpu.x[1], 0x10);
        assert_eq!(cpu.x[2], 1);
        assert_eq!(cpu.x[30], 0xEE);
        assert_eq!(cpu.pc, 0xEF);
        assert_eq!(cpu.sp, 0x20);
        assert_eq!(cpu.nzcv, 0xF000_0000);
        assert_eq!(cpu.tpidr, 0x30);
        assert_eq!(cpu.x[19], 0x40);
    }

    #[test]
    fn indirect_call_publishes_link_and_target_before_dispatch() {
        let mut cpu = blank_cpu();
        cpu.sp = 0x20;
        call_guest(
            &mut cpu,
            GuestCall::Indirect {
                target: 0x7000_0040,
                link: 0x2008,
                dispatch: see_entry,
            },
        );
        assert_eq!(cpu.x[0], 0x2008);
        assert_eq!(cpu.x[1], 0x7000_0040);
        assert_eq!(cpu.x[2], 1);
        assert_eq!(cpu.sp, 0x20);
    }

    #[test]
    fn tail_direct_does_not_write_the_link() {
        let mut cpu = blank_cpu();
        cpu.x[30] = 0x99;
        cpu.pc = 0x10;
        cpu.sp = 0x20;
        tail_exit(&mut cpu, TailExit::Direct(see_tail));
        assert_eq!(cpu.x[0], 0x99);
        assert_eq!(cpu.x[1], 0x10);
        assert_eq!(cpu.x[2], 2);
        assert_eq!(cpu.x[30], 0x99);
        assert_eq!(cpu.pc, 0x10);
        assert_eq!(cpu.sp, 0x20);
    }

    #[test]
    fn tail_indirect_writes_pc_and_keeps_the_link() {
        let mut cpu = blank_cpu();
        cpu.x[30] = 0x99;
        cpu.sp = 0x20;
        tail_exit(
            &mut cpu,
            TailExit::Indirect {
                target: 0x7000_0080,
                dispatch: see_tail,
            },
        );
        assert_eq!(cpu.x[0], 0x99);
        assert_eq!(cpu.x[1], 0x7000_0080);
        assert_eq!(cpu.x[30], 0x99);
        assert_eq!(cpu.sp, 0x20);
    }
}
