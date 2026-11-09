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
