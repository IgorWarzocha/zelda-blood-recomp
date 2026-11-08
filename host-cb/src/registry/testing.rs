//! Cpu fixture shared by registry tests. `Cpu` has no default.

use cpu::Cpu;

pub(super) extern "C" fn nop(_: *mut Cpu) {}

pub(super) extern "C" fn other(_: *mut Cpu) {}

pub(super) fn fresh_cpu() -> Cpu {
    Cpu {
        x: [0; 32],
        sp: 0,
        pc: 0,
        nzcv: 0,
        tpidr: 0,
        tpidrro: 0,
        excl_addr: 0,
        excl_val: 0,
        thread: std::ptr::null_mut(),
        fpcr: 0,
        fpsr: 0,
        excl_val_hi: 0,
        guest_jumps: std::ptr::null_mut(),
        _pad: [0; 160],
        v: [0; 32],
    }
}
