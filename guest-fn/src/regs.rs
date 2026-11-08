//! Register file fields a call reads or writes.
//!
//! `cpu::Cpu` keeps them at the offsets in `runtime/cpu.h`.

use crate::Gpr;

/// Fields a call reads or writes.
pub trait RegisterFile {
    fn gpr(&mut self, reg: Gpr) -> &mut u64;
    fn pc(&mut self) -> &mut u64;
    fn fpcr(&self) -> u64;
}

impl RegisterFile for cpu::Cpu {
    fn gpr(&mut self, reg: Gpr) -> &mut u64 {
        &mut self.x[reg.index() as usize]
    }

    fn pc(&mut self) -> &mut u64 {
        &mut self.pc
    }

    fn fpcr(&self) -> u64 {
        self.fpcr
    }
}

/// Zero `Cpu`. Every field is an integer or a raw pointer.
#[cfg(test)]
pub(crate) fn blank_cpu() -> cpu::Cpu {
    cpu::Cpu {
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
        // Bytes between `guest_jumps` and `v`. `runtime/cpu.h` puts `v` at 512.
        _pad: [0; 160],
        v: [0; 32],
    }
}
