//! Host-to-guest call. `rt_call` in `runtime/host.h` and `runtime/hostfn.c`.

use crate::fpcr::rt_fpcr_sync;
use crate::gpr::ARG_GPRS;
use crate::{Gpr, GuestFn, HostCall, RT_RET_HOST, RegisterFile};

/// Writes `call`'s arguments to x0 onward, saves x30 and pc, sets x30 to
/// [`RT_RET_HOST`] and pc to the target, syncs FPCR, calls `dispatch`,
/// restores x30 and pc, and returns x0. Does not write SP. Does not seal
/// the dispatch table. The caller does that before the first guest entry.
///
/// `dispatch` is `rt_dispatch`. It enters the function at pc and returns here
/// when that function's C return runs.
pub fn rt_call<C: RegisterFile>(cpu: &mut C, call: HostCall, dispatch: GuestFn<C>) -> u64 {
    for (reg, arg) in ARG_GPRS.into_iter().zip(call.args().iter().copied()) {
        *cpu.gpr(reg) = arg;
    }
    let link = *cpu.gpr(Gpr::X30);
    let return_pc = *cpu.pc();
    *cpu.gpr(Gpr::X30) = RT_RET_HOST;
    *cpu.pc() = call.target();
    rt_fpcr_sync(cpu.fpcr());
    dispatch(std::ptr::from_mut(cpu));
    *cpu.gpr(Gpr::X30) = link;
    *cpu.pc() = return_pc;
    *cpu.gpr(Gpr::X0)
}
