//! Guest function types and the calling convention they use.
//!
//! A [`GuestFn`] is the host entry of one lifted function or one host function.
//! `C` is the guest register file. Guest arguments and results stay in that
//! record. Dispatch, module loading, and the register file live elsewhere.
//!
//! Roles follow `runtime/host.h`, `runtime/hostfn.c`, `recomp/regs.py`, and
//! `recomp/gen.py`.

use std::fmt;

/// Lifted guest function or host function.
///
/// `C` is the guest register file (`Cpu` in `runtime/cpu.h`). The host ABI
/// takes one pointer and returns void: `typedef void (*GuestFn)(Cpu *)`.
///
/// A host function may clobber x0-x18, v0-v7, and v16-v31. It must preserve
/// x19-x29, SP, v8-v15, and tpidr. It returns with a C return. On entry, pc
/// is that function's synthetic address.
pub type GuestFn<C> = extern "C" fn(*mut C);

/// Base of the synthetic host-function window. `RT_HOSTFN_BASE`.
pub const RT_HOSTFN_BASE: u64 = 0x70_2000_0000;

/// Size of that window. One mebibyte. `RT_HOSTFN_SIZE`.
pub const RT_HOSTFN_SIZE: u64 = 0x10_0000;

/// Bytes between host-function addresses. `RT_HOSTFN_BASE + 16 * i`.
pub const RT_HOSTFN_STRIDE: u64 = 16;

/// Link value `rt_call` writes to x30. A guest jump here is fatal. `RT_RET_HOST`.
pub const RT_RET_HOST: u64 = 0x7020_0ff0_00;

/// `rt_call` accepts at most this many integer arguments. It does not use the stack.
pub const RT_CALL_MAX_ARGS: u8 = 8;

/// A host function must leave SP as it found it.
pub const HOST_FN_PRESERVES_SP: bool = true;

/// A host function must leave `Cpu.tpidr` as it found it.
pub const HOST_FN_PRESERVES_TPIDR: bool = true;

/// NZCV is not passed into a call and is not returned. `recomp/flags.py`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlagsAcrossCall {
    Discarded,
}

pub const NZCV_ACROSS_CALL: FlagsAcrossCall = FlagsAcrossCall::Discarded;

/// `Cpu.x` index. x0-x30. x31 is unused. SP is `Cpu.sp`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Gpr(u8);

impl Gpr {
    pub const X0: Self = Self(0);
    pub const X7: Self = Self(7);
    pub const X8: Self = Self(8);
    pub const X18: Self = Self(18);
    pub const X19: Self = Self(19);
    pub const X29: Self = Self(29);
    pub const X30: Self = Self(30);

    pub const fn new(index: u8) -> Option<Self> {
        if index < 31 {
            Some(Self(index))
        } else {
            None
        }
    }

    pub const fn index(self) -> u8 {
        self.0
    }
}

/// `Cpu.v` index. v0-v31. Each register is 16 bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct VecReg(u8);

impl VecReg {
    pub const V0: Self = Self(0);
    pub const V7: Self = Self(7);
    pub const V8: Self = Self(8);
    pub const V15: Self = Self(15);
    pub const V16: Self = Self(16);
    pub const V31: Self = Self(31);

    pub const fn new(index: u8) -> Option<Self> {
        if index < 32 {
            Some(Self(index))
        } else {
            None
        }
    }

    pub const fn index(self) -> u8 {
        self.0
    }
}

/// AAPCS64 class of a general-purpose register.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GprClass {
    /// x0-x7. Integer and pointer arguments and results.
    ArgResult,
    /// x8. Address of an indirect result.
    IndirectResult,
    /// x9-x15. Caller-saved temporaries.
    Temporary,
    /// x16-x17. IP0 and IP1.
    IntraProcedure,
    /// x18. Platform register. The guest thread pointer is `Cpu.tpidr`.
    Platform,
    /// x19-x28. Callee-saved.
    CalleeSaved,
    /// x29. Frame pointer. Callee-saved.
    FramePointer,
    /// x30. Link register.
    Link,
}

/// What a host `GuestFn` may do to a general-purpose register. `runtime/host.h`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostGprDuty {
    /// x0-x18. The function may overwrite these.
    Clobber,
    /// x19-x29. The function must leave these as it found them.
    Preserve,
    /// x30. `host.h` lists neither clobber nor preserve. The generator writes
    /// the link before a call and reloads x30 from `Cpu` afterwards.
    Link,
}

/// Vector register class for a host `GuestFn`.
///
/// The generator's post-call reload covers general-purpose registers and SP.
/// Vector values stay in `Cpu.v`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VecClass {
    /// v0-v7. Floating-point and SIMD arguments and results. A host function may clobber these.
    ArgResult,
    /// v8-v15. A host function must preserve the whole register.
    Preserved,
    /// v16-v31. A host function may clobber these.
    Temporary,
}

/// Whether the generator reloads a register from `Cpu` after an ordinary call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AfterCall {
    /// Read the local back from `Cpu`.
    Reload,
    /// The local still matches `Cpu`.
    Keep,
}

/// `gen.py` trusts AAPCS64 callee-saved registers unless `--no-callee-saved-trust` is set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalleeSavedTrust {
    /// Default. The callee preserves x19-x29 and SP.
    Trusted,
    /// Reload x19-x29 and SP as well.
    Untrusted,
}

/// Where an integer or pointer argument sits. `arg_x` in `runtime/host.h`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntArg {
    Reg(Gpr),
    /// Byte offset from SP: `8 * (index - 8)`.
    Stack(u64),
}

/// Where a `GuestFn` writes a scalar result. `ret_x`, `ret_s`, and `ret_d`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReturnSlot {
    /// Integer and pointer result in x0.
    X0,
    /// `f32` result in the low 32 bits of v0.
    V0Float,
    /// `f64` result in the low 64 bits of v0.
    V0Double,
}

/// Direct or indirect guest call. Both write x30 before entry.
#[derive(Clone, Copy, Debug)]
pub enum GuestCall<C> {
    /// `func(cpu)` after x30 = `link`. The target is a function in the same module.
    Direct { func: GuestFn<C>, link: u64 },
    /// pc = `target`, then dispatch, after x30 = `link`. BL outside the module, and BLR.
    Indirect { target: u64, link: u64 },
}

/// Tail branch. `musttail` of the same signature. Does not write x30.
#[derive(Clone, Copy, Debug)]
pub enum TailExit<C> {
    Direct(GuestFn<C>),
    Indirect { target: u64 },
}

/// Host-to-guest arguments for [`rt_call`]. At most [`RT_CALL_MAX_ARGS`] values, each a `u64`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostCall {
    target: u64,
    args: [u64; RT_CALL_MAX_ARGS as usize],
    arg_count: u8,
}

/// Why a call stub returned no result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallError {
    /// The call is not implemented.
    NotImplemented,
    /// More than [`RT_CALL_MAX_ARGS`] integer arguments.
    ArgCount { count: usize, max: u8 },
}

impl Gpr {
    pub const fn class(self) -> GprClass {
        let i = self.0;
        if i <= 7 {
            GprClass::ArgResult
        } else if i == 8 {
            GprClass::IndirectResult
        } else if i <= 15 {
            GprClass::Temporary
        } else if i <= 17 {
            GprClass::IntraProcedure
        } else if i == 18 {
            GprClass::Platform
        } else if i <= 28 {
            GprClass::CalleeSaved
        } else if i == 29 {
            GprClass::FramePointer
        } else {
            GprClass::Link
        }
    }

    pub const fn host_duty(self) -> HostGprDuty {
        let i = self.0;
        if i <= 18 {
            HostGprDuty::Clobber
        } else if i <= 29 {
            HostGprDuty::Preserve
        } else {
            HostGprDuty::Link
        }
    }

    /// Reload set for an ordinary call. Trusted mode reloads x0-x18 and x30.
    pub const fn after_call(self, trust: CalleeSavedTrust) -> AfterCall {
        match trust {
            CalleeSavedTrust::Untrusted => AfterCall::Reload,
            CalleeSavedTrust::Trusted => {
                let i = self.0;
                if i <= 18 || i == 30 {
                    AfterCall::Reload
                } else {
                    AfterCall::Keep
                }
            }
        }
    }
}

impl VecReg {
    pub const fn class(self) -> VecClass {
        let i = self.0;
        if i <= 7 {
            VecClass::ArgResult
        } else if i <= 15 {
            VecClass::Preserved
        } else {
            VecClass::Temporary
        }
    }
}

/// SP after an ordinary call. Trusted mode keeps it. `recomp/regs.py`.
pub const fn sp_after_call(trust: CalleeSavedTrust) -> AfterCall {
    match trust {
        CalleeSavedTrust::Trusted => AfterCall::Keep,
        CalleeSavedTrust::Untrusted => AfterCall::Reload,
    }
}

/// Integer argument `index`. The first eight use x0-x7. The rest are stack slots.
pub const fn int_arg(index: u32) -> IntArg {
    if index < 8 {
        IntArg::Reg(Gpr(index as u8))
    } else {
        IntArg::Stack(8 * (index as u64 - 8))
    }
}

/// SIMD argument register. Scalar float and double arguments use v0-v7, one register each.
pub const fn simd_arg(index: u8) -> Option<VecReg> {
    if index < 8 {
        Some(VecReg(index))
    } else {
        None
    }
}

/// Synthetic address of host function `index`. `None` once the slot leaves the window.
pub const fn host_fn_address(index: u32) -> Option<u64> {
    let offset = RT_HOSTFN_STRIDE.wrapping_mul(index as u64);
    if offset >= RT_HOSTFN_SIZE {
        None
    } else {
        Some(RT_HOSTFN_BASE + offset)
    }
}

impl HostCall {
    /// `target` is the guest address to dispatch. `args` are written to x0 onward.
    pub fn new(target: u64, args: &[u64]) -> Result<Self, CallError> {
        if args.len() > RT_CALL_MAX_ARGS as usize {
            return Err(CallError::ArgCount {
                count: args.len(),
                max: RT_CALL_MAX_ARGS,
            });
        }
        let mut stored = [0; RT_CALL_MAX_ARGS as usize];
        stored[..args.len()].copy_from_slice(args);
        Ok(Self {
            target,
            args: stored,
            arg_count: args.len() as u8,
        })
    }

    pub const fn target(self) -> u64 {
        self.target
    }

    pub fn args(&self) -> &[u64] {
        &self.args[..self.arg_count as usize]
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::NotImplemented => write!(f, "guest call is not implemented"),
            CallError::ArgCount { count, max } => {
                write!(f, "rt_call takes at most {max} arguments, got {count}")
            }
        }
    }
}

impl std::error::Error for CallError {}

/// Enter a lifted call.
///
/// Stub: does not write x30, does not call `func`, and does not dispatch.
pub fn call_guest<C>(cpu: *mut C, call: GuestCall<C>) -> Result<(), CallError> {
    let _ = (cpu, call);
    Err(CallError::NotImplemented)
}

/// Enter a tail branch.
///
/// Stub: does not tail-call and does not dispatch.
pub fn tail_exit<C>(cpu: *mut C, exit: TailExit<C>) -> Result<(), CallError> {
    let _ = (cpu, exit);
    Err(CallError::NotImplemented)
}

/// Host-to-guest call. `rt_call`.
///
/// A finished port saves x30 and pc, stores the arguments, sets x30 to
/// [`RT_RET_HOST`], sets pc to the target, syncs the guest FPCR, dispatches,
/// restores x30 and pc, and returns x0. It does not change SP.
///
/// Stub: does not dispatch. Returns [`CallError::NotImplemented`].
pub fn rt_call<C>(cpu: *mut C, call: HostCall) -> Result<u64, CallError> {
    let _ = (cpu, call);
    Err(CallError::NotImplemented)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpr_rejects_x31() {
        assert!(Gpr::new(30).is_some());
        assert!(Gpr::new(31).is_none());
        assert!(VecReg::new(31).is_some());
        assert!(VecReg::new(32).is_none());
    }

    #[test]
    fn classes_match_aapcs64() {
        assert_eq!(Gpr::X0.class(), GprClass::ArgResult);
        assert_eq!(Gpr::X8.class(), GprClass::IndirectResult);
        assert_eq!(Gpr::new(9).unwrap().class(), GprClass::Temporary);
        assert_eq!(Gpr::new(16).unwrap().class(), GprClass::IntraProcedure);
        assert_eq!(Gpr::X18.class(), GprClass::Platform);
        assert_eq!(Gpr::X19.class(), GprClass::CalleeSaved);
        assert_eq!(Gpr::X29.class(), GprClass::FramePointer);
        assert_eq!(Gpr::X30.class(), GprClass::Link);
        assert_eq!(VecReg::V0.class(), VecClass::ArgResult);
        assert_eq!(VecReg::V8.class(), VecClass::Preserved);
        assert_eq!(VecReg::V16.class(), VecClass::Temporary);
    }

    #[test]
    fn call_reload_set() {
        let trust = CalleeSavedTrust::Trusted;
        assert_eq!(Gpr::X0.after_call(trust), AfterCall::Reload);
        assert_eq!(Gpr::X18.after_call(trust), AfterCall::Reload);
        assert_eq!(Gpr::X19.after_call(trust), AfterCall::Keep);
        assert_eq!(Gpr::X29.after_call(trust), AfterCall::Keep);
        assert_eq!(Gpr::X30.after_call(trust), AfterCall::Reload);
        assert_eq!(sp_after_call(trust), AfterCall::Keep);
        assert_eq!(
            Gpr::X19.after_call(CalleeSavedTrust::Untrusted),
            AfterCall::Reload
        );
        assert_eq!(
            sp_after_call(CalleeSavedTrust::Untrusted),
            AfterCall::Reload
        );
        assert_eq!(NZCV_ACROSS_CALL, FlagsAcrossCall::Discarded);
    }

    #[test]
    fn host_function_duties() {
        assert_eq!(Gpr::X18.host_duty(), HostGprDuty::Clobber);
        assert_eq!(Gpr::X19.host_duty(), HostGprDuty::Preserve);
        assert_eq!(Gpr::X30.host_duty(), HostGprDuty::Link);
        assert!(HOST_FN_PRESERVES_SP);
        assert!(HOST_FN_PRESERVES_TPIDR);
    }

    #[test]
    fn argument_slots() {
        assert_eq!(int_arg(0), IntArg::Reg(Gpr::X0));
        assert_eq!(int_arg(7), IntArg::Reg(Gpr::X7));
        assert_eq!(int_arg(8), IntArg::Stack(0));
        assert_eq!(int_arg(9), IntArg::Stack(8));
        assert_eq!(simd_arg(7), Some(VecReg::V7));
        assert_eq!(simd_arg(8), None);
    }

    #[test]
    fn host_window_and_call_bounds() {
        assert_eq!(host_fn_address(0), Some(RT_HOSTFN_BASE));
        assert_eq!(host_fn_address(1), Some(RT_HOSTFN_BASE + RT_HOSTFN_STRIDE));
        let last = (RT_HOSTFN_SIZE / RT_HOSTFN_STRIDE) - 1;
        assert_eq!(
            host_fn_address(last as u32),
            Some(RT_HOSTFN_BASE + last * RT_HOSTFN_STRIDE)
        );
        assert_eq!(host_fn_address(last as u32 + 1), None);
        assert!(RT_RET_HOST >= RT_HOSTFN_BASE);
        assert!(RT_RET_HOST < RT_HOSTFN_BASE + RT_HOSTFN_SIZE);

        assert!(HostCall::new(1, &[0; 9]).is_err());
        let call = HostCall::new(RT_RET_HOST, &[3, 4]).unwrap();
        assert_eq!(call.target(), RT_RET_HOST);
        assert_eq!(call.args(), &[3, 4]);
        assert_eq!(
            rt_call::<()>(std::ptr::null_mut(), call),
            Err(CallError::NotImplemented)
        );
        assert_eq!(
            call_guest::<()>(
                std::ptr::null_mut(),
                GuestCall::Indirect { target: 1, link: 5 }
            ),
            Err(CallError::NotImplemented)
        );
        assert_eq!(
            tail_exit::<()>(std::ptr::null_mut(), TailExit::Indirect { target: 1 }),
            Err(CallError::NotImplemented)
        );
    }
}
