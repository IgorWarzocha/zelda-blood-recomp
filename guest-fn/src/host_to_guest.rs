//! Host-to-guest call. `rt_call` in `runtime/host.h` and `runtime/hostfn.c`.

use crate::fpcr::rt_fpcr_sync;
use crate::gpr::ARG_GPRS;
use crate::{Gpr, GuestFn, HostCall, RegisterFile, RT_RET_HOST};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regs::blank_cpu;
    use crate::HostCall;

    extern "C" fn guest_body(cpu: *mut cpu::Cpu) {
        // SAFETY: `cpu` is the exclusive register file for this entry.
        unsafe {
            let cpu = &mut *cpu;
            for i in 0..8 {
                cpu.x[19 + i] = cpu.x[i];
            }
            cpu.x[27] = cpu.x[30];
            cpu.x[28] = cpu.pc;
            cpu.x[0] = 0x60;
            cpu.x[30] = 0x61;
            cpu.pc = 0x62;
            cpu.sp = cpu.sp.wrapping_add(16);
        }
    }

    #[test]
    fn restores_link_and_pc_and_returns_x0() {
        let mut cpu = blank_cpu();
        cpu.x[2] = 0x222;
        cpu.x[30] = 0xABC;
        cpu.pc = 0xDEF;
        cpu.sp = 0x1000;
        cpu.x[29] = 0x29;
        let call = HostCall::new(0x7000_0100, &[3, 4]).unwrap();
        let result = rt_call(&mut cpu, call, guest_body);
        assert_eq!(result, 0x60);
        assert_eq!(cpu.x[0], 0x60);
        assert_eq!(cpu.x[30], 0xABC);
        assert_eq!(cpu.pc, 0xDEF);
        assert_eq!(cpu.sp, 0x1010);
        assert_eq!(cpu.x[19], 3);
        assert_eq!(cpu.x[20], 4);
        assert_eq!(cpu.x[21], 0x222);
        assert_eq!(cpu.x[27], RT_RET_HOST);
        assert_eq!(cpu.x[28], 0x7000_0100);
        assert_eq!(cpu.x[29], 0x29);
    }

    extern "C" fn inner_body(cpu: *mut cpu::Cpu) {
        // SAFETY: `cpu` is the exclusive register file for this entry.
        unsafe {
            let cpu = &mut *cpu;
            cpu.x[21] = cpu.x[0];
            cpu.x[22] = cpu.x[30];
            cpu.x[23] = cpu.pc;
            cpu.x[0] = 0x55;
            cpu.x[30] = 1;
            cpu.pc = 2;
        }
    }

    extern "C" fn outer_body(cpu: *mut cpu::Cpu) {
        // SAFETY: `cpu` is the exclusive register file for this entry.
        unsafe {
            let cpu = &mut *cpu;
            let entry_x0 = cpu.x[0];
            let entry_link = cpu.x[30];
            let entry_pc = cpu.pc;
            let Ok(call) = HostCall::new(0x999, &[7]) else {
                cpu.x[0] = 0;
                return;
            };
            let value = rt_call(cpu, call, inner_body);
            cpu.x[20] = entry_x0;
            cpu.x[24] = entry_link;
            cpu.x[25] = entry_pc;
            cpu.x[26] = cpu.x[30];
            cpu.x[27] = cpu.pc;
            cpu.x[0] = value;
        }
    }

    #[test]
    fn nested_call_restores_the_outer_link_before_returning() {
        let mut cpu = blank_cpu();
        cpu.x[30] = 0xABC;
        cpu.pc = 0xDEF;
        cpu.x[0] = 0x70;
        let result = rt_call(&mut cpu, HostCall::new(0x100, &[]).unwrap(), outer_body);
        assert_eq!(result, 0x55);
        assert_eq!(cpu.x[30], 0xABC);
        assert_eq!(cpu.pc, 0xDEF);
        assert_eq!(cpu.x[20], 0x70);
        assert_eq!(cpu.x[21], 7);
        assert_eq!(cpu.x[22], RT_RET_HOST);
        assert_eq!(cpu.x[23], 0x999);
        assert_eq!(cpu.x[24], RT_RET_HOST);
        assert_eq!(cpu.x[25], 0x100);
        assert_eq!(cpu.x[26], RT_RET_HOST);
        assert_eq!(cpu.x[27], 0x100);
        assert_eq!(cpu.x[0], 0x55);
    }

    #[test]
    fn writes_eight_arguments_and_not_x8() {
        let mut cpu = blank_cpu();
        cpu.x[8] = 0x88;
        let args = [10, 11, 12, 13, 14, 15, 16, 17];
        let call = HostCall::new(0x42, &args).unwrap();
        rt_call(&mut cpu, call, guest_body);
        for i in 0..8 {
            assert_eq!(cpu.x[19 + i], args[i]);
        }
        assert_eq!(cpu.x[8], 0x88);
    }
}
