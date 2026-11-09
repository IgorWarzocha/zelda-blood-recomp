//! Guest function types and the AAPCS64 calls they use.
//!
//! A [`GuestFn`] is the host entry of one lifted function or one host function.
//! Arguments and results stay in the guest register file. The flat address
//! table and module loading live elsewhere. An indirect entry receives
//! `rt_dispatch` as a [`GuestFn`].
//!
//! Roles follow `runtime/host.h`, `runtime/cpu.h`, `runtime/hostfn.c`,
//! `recomp/regs.py`, and `recomp/gen.py`.

mod arg;
mod call;
mod fpcr;
mod gpr;
mod host_call;
mod host_to_guest;
mod regs;
mod reload;
mod signature;

pub use arg::{IntArg, ReturnSlot, int_arg, simd_arg};
pub use call::{GuestCall, TailExit, call_guest, tail_exit};
pub use fpcr::rt_fpcr_sync;
pub use gpr::{Gpr, GprClass, HostGprDuty, VecClass, VecReg};
pub use host_call::{CallError, HostCall};
pub use host_to_guest::rt_call;
pub use regs::RegisterFile;
pub use reload::{AfterCall, CalleeSavedTrust, FlagsAcrossCall, NZCV_ACROSS_CALL, sp_after_call};
pub use signature::{
    GuestFn, HOST_FN_PRESERVES_SP, HOST_FN_PRESERVES_TPIDR, RT_CALL_MAX_ARGS, RT_HOSTFN_BASE,
    RT_HOSTFN_SIZE, RT_HOSTFN_STRIDE, RT_RET_HOST, host_fn_address,
};
