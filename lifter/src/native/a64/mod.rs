//! Kirikae scalar IR, separated by instruction class. Unsupported classes
//! remain a compiler capability error; they never become executable stubs.
#![allow(dead_code)]
mod bits;
mod branch;
mod common;
pub(super) mod extended;
pub(super) mod fp;
pub(super) mod fp_status;
mod imm;
pub mod ir;
mod memory;
pub mod ops;
pub(super) mod ordered;
pub(super) mod pointer_auth;
mod register;
mod transfers;
mod vector;
pub(super) mod vector_copy;
pub(in crate::native) mod vector_int;
pub(in crate::native) mod vector_memory;

pub fn lift(pc: u64, w: u32) -> Option<ir::Insn> {
    let stmts = match (w >> 25) & 0xf {
        0b1000 | 0b1001 => imm::dp_imm(pc, w),
        0b1010 | 0b1011 => branch::branch_sys(pc, w),
        0b0100 | 0b0110 | 0b1100 | 0b1110 => memory::load_store(pc, w),
        0b0101 | 0b1101 => register::dp_reg(w),
        0b1111 => transfers::fmov(w),
        _ => None,
    }?;
    Some(ir::Insn {
        addr: pc,
        word: w,
        stmts,
    })
}
