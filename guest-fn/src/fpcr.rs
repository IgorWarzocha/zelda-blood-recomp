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
