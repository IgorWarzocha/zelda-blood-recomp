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
