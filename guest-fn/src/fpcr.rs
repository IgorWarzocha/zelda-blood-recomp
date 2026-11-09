//! `rt_fpcr_sync` in `runtime/cpu.h`.
//!
//! On x86-64, FPCR.FZ becomes MXCSR FTZ|DAZ and the rounding control is forced
//! to nearest. Other MXCSR bits stay. On AArch64 the host FPCR is the guest
//! FPCR, so this is a no-op.

/// FPCR.FZ. On x86 this bit selects MXCSR FTZ|DAZ.
const FPCR_FZ: u64 = 1 << 24;

/// MXCSR bits this sync replaces: FTZ `0x8000`, DAZ `0x40`, RC `0x6000`.
const MXCSR_CONTROL: u32 = 0xE040;

/// FTZ|DAZ. Rounding mode stays nearest because RC is cleared, not set.
const MXCSR_FLUSH: u32 = 0x8040;

/// Mirror guest FPCR into the host MXCSR on x86-64.
pub fn rt_fpcr_sync(fpcr: u64) {
    #[cfg(target_arch = "x86_64")]
    {
        let cur = mxcsr();
        let flush = if fpcr & FPCR_FZ != 0 { MXCSR_FLUSH } else { 0 };
        let want = (cur & !MXCSR_CONTROL) | flush;
        if cur != want {
            set_mxcsr(want);
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = fpcr;
    }
}

#[cfg(target_arch = "x86_64")]
fn mxcsr() -> u32 {
    let mut value = 0u32;
    // SAFETY: `stmxcsr` writes MXCSR into `value`. x86-64 always has SSE.
    unsafe {
        std::arch::asm!(
            "stmxcsr [{ptr}]",
            ptr = in(reg) &mut value,
            options(nostack, preserves_flags),
        );
    }
    value
}

#[cfg(target_arch = "x86_64")]
fn set_mxcsr(value: u32) {
    // SAFETY: `ldmxcsr` loads MXCSR from `value`. The caller passes the current
    // MXCSR with only FTZ, DAZ, and RC replaced.
    unsafe {
        std::arch::asm!(
            "ldmxcsr [{ptr}]",
            ptr = in(reg) &value,
            options(nostack, preserves_flags),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "x86_64")]
    struct MxcsrGuard(u32);

    #[cfg(target_arch = "x86_64")]
    impl Drop for MxcsrGuard {
        fn drop(&mut self) {
            set_mxcsr(self.0);
        }
    }

    #[cfg(target_arch = "x86_64")]
    extern "C" fn see_mxcsr(cpu: *mut cpu::Cpu) {
        // SAFETY: `cpu` is the exclusive register file for this entry.
        unsafe { (*cpu).x[0] = mxcsr() as u64 }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn rt_call_syncs_mxcsr_before_dispatch() {
        use crate::regs::blank_cpu;
        use crate::{HostCall, rt_call};

        let _guard = MxcsrGuard(mxcsr());
        let mut cpu = blank_cpu();
        set_mxcsr(mxcsr() | MXCSR_CONTROL);
        cpu.fpcr = 0;
        rt_call(&mut cpu, HostCall::new(1, &[]).unwrap(), see_mxcsr);
        assert_eq!(cpu.x[0] as u32 & MXCSR_CONTROL, 0);

        set_mxcsr(mxcsr() & !MXCSR_CONTROL);
        cpu.fpcr = FPCR_FZ;
        rt_call(&mut cpu, HostCall::new(1, &[]).unwrap(), see_mxcsr);
        assert_eq!(cpu.x[0] as u32 & MXCSR_CONTROL, MXCSR_FLUSH);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn an_ordinary_call_does_not_sync_mxcsr() {
        use crate::regs::blank_cpu;
        use crate::{GuestCall, call_guest};

        extern "C" fn leave(cpu: *mut cpu::Cpu) {
            let _ = cpu;
        }

        let _guard = MxcsrGuard(mxcsr());
        let mut cpu = blank_cpu();
        let before = mxcsr() | MXCSR_CONTROL;
        set_mxcsr(before);
        cpu.fpcr = 0;
        call_guest(
            &mut cpu,
            GuestCall::Direct {
                func: leave,
                link: 4,
            },
        );
        assert_eq!(mxcsr(), before);
    }
}
