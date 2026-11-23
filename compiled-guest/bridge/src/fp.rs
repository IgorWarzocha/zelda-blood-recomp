use crate::frame::{base, current};
use cpu::Cpu;
use std::{arch::asm, ptr};

/// glibc x86-64 fenv_t: x87 environment and MXCSR (not FP register contents).
/// libc owns the exact x87 environment encoding.
#[derive(Clone, Copy)]
#[repr(C, align(4))]
pub struct Env([u8; 32]);

unsafe extern "C" {
    fn fegetenv(env: *mut Env) -> libc::c_int;
    fn fesetenv(env: *const Env) -> libc::c_int;
}

impl Env {
    #[inline]
    pub unsafe fn capture() -> Self {
        let mut env = Self([0; 32]);
        fegetenv(&mut env);
        env
    }

    #[inline]
    pub unsafe fn restore(&self) {
        fesetenv(self);
    }
}

pub unsafe fn reset(cpu: *const Cpu) {
    fesetenv(ptr::without_provenance(usize::MAX)); // glibc FE_DFL_ENV
    sync(cpu);
}

#[inline]
pub unsafe fn sync(cpu: *const Cpu) {
    let mut current: u32 = 0;
    asm!("stmxcsr [{p}]", p = in(reg) &mut current, options(nostack, preserves_flags));
    let flush = if (*cpu).fpcr & (1 << 24) != 0 {
        0x8040
    } else {
        0
    };
    let wanted = (current & !0xe040) | flush;
    if current != wanted {
        asm!("ldmxcsr [{p}]", p = in(reg) &wanted, options(nostack, preserves_flags, readonly));
    }
}

pub unsafe fn host() {
    let frame = current();
    let host = if !(*frame).previous.is_null() || base().is_null() {
        frame
    } else {
        base()
    };
    (*host).caller_fp.restore();
}

/// Native code calls this after publishing a write to Cpu.fpcr.
#[unsafe(no_mangle)]
unsafe extern "C" fn cg_guest_fpcr_sync(cpu: *const Cpu) {
    sync(cpu);
}
