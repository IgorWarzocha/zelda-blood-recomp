use crate::frame::{base, current};
use cpu::Cpu;
use std::arch::asm;

/// Preserve the exact 32-byte `Frame` ABI slot while saving/restoring only MXCSR.
#[derive(Clone, Copy)]
#[repr(C, align(4))]
pub struct Env {
    mxcsr: u32,
    _pad: [u32; 7],
}

impl Env {
    #[inline]
    pub unsafe fn capture() -> Self {
        let mut mxcsr: u32 = 0;
        unsafe { asm!("stmxcsr [{p}]", p = in(reg) &mut mxcsr, options(nostack, preserves_flags)) };
        Self {
            mxcsr,
            _pad: [0; 7],
        }
    }

    #[inline]
    pub unsafe fn restore(&self) {
        let mut cur: u32 = 0;
        unsafe {
            asm!("stmxcsr [{p}]", p = in(reg) &mut cur, options(nostack, preserves_flags));
            if cur != self.mxcsr {
                asm!("ldmxcsr [{p}]", p = in(reg) &self.mxcsr, options(nostack, preserves_flags, readonly));
            }
        }
    }

    #[inline]
    pub unsafe fn restore_from(&self, cur: u32) {
        if cur != self.mxcsr {
            unsafe {
                asm!("ldmxcsr [{p}]", p = in(reg) &self.mxcsr, options(nostack, preserves_flags, readonly));
            }
        }
    }

    #[inline]
    pub unsafe fn restore_and_sync(&self, cpu: *const Cpu) {
        let flush = unsafe {
            if (*cpu).fpcr & (1 << 24) != 0 {
                0x8040
            } else {
                0
            }
        };
        let wanted = (self.mxcsr & !0xe040) | flush;
        let mut cur: u32 = 0;
        unsafe {
            asm!("stmxcsr [{p}]", p = in(reg) &mut cur, options(nostack, preserves_flags));
            if cur != wanted {
                asm!("ldmxcsr [{p}]", p = in(reg) &wanted, options(nostack, preserves_flags, readonly));
            }
        }
    }

    #[inline]
    pub fn raw(&self) -> u32 {
        self.mxcsr
    }
}

pub unsafe fn host_from(cur: u32) {
    unsafe {
        let frame = current();
        let host = if !(*frame).previous.is_null() || base().is_null() {
            frame
        } else {
            base()
        };
        (*host).caller_fp.restore_from(cur);
    }
}

pub unsafe fn reset(cpu: *const Cpu) {
    let flush = unsafe {
        if (*cpu).fpcr & (1 << 24) != 0 {
            0x8040
        } else {
            0
        }
    };
    let wanted: u32 = 0x1f80 | flush;
    let mut cur: u32 = 0;
    unsafe {
        asm!("stmxcsr [{p}]", p = in(reg) &mut cur, options(nostack, preserves_flags));
        if cur != wanted {
            asm!("ldmxcsr [{p}]", p = in(reg) &wanted, options(nostack, preserves_flags, readonly));
        }
    }
}

#[inline]
pub unsafe fn sync(cpu: *const Cpu) {
    let mut current: u32 = 0;
    unsafe {
        asm!("stmxcsr [{p}]", p = in(reg) &mut current, options(nostack, preserves_flags));
    }
    let flush = unsafe {
        if (*cpu).fpcr & (1 << 24) != 0 {
            0x8040
        } else {
            0
        }
    };
    let wanted = (current & !0xe040) | flush;
    if current != wanted {
        unsafe {
            asm!("ldmxcsr [{p}]", p = in(reg) &wanted, options(nostack, preserves_flags, readonly));
        }
    }
}

pub unsafe fn host() {
    unsafe {
        let frame = current();
        let host = if !(*frame).previous.is_null() || base().is_null() {
            frame
        } else {
            base()
        };
        (*host).caller_fp.restore();
    }
}

/// Native code calls this after publishing a write to Cpu.fpcr.
#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_fpcr_sync(cpu: *const Cpu) {
    unsafe { sync(cpu) };
}
