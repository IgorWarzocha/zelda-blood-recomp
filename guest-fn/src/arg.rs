//! Where an integer, pointer, or SIMD argument sits, and where a scalar result is written.
//!
//! `arg_x`, `arg_s`, `arg_d`, `ret_x`, `ret_s`, and `ret_d` in `runtime/host.h`.

use crate::{Gpr, VecReg};

/// Where an integer or pointer argument sits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntArg {
    Reg(Gpr),
    /// Byte offset from SP: `8 * (index - 8)`.
    Stack(u64),
}

/// Where a `GuestFn` writes a scalar result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReturnSlot {
    /// Integer and pointer result in x0.
    X0,
    /// `f32` result in the low 32 bits of v0.
    V0Float,
    /// `f64` result in the low 64 bits of v0.
    V0Double,
}

/// Integer argument `index`. The first eight use x0-x7. The rest are stack slots.
pub const fn int_arg(index: u32) -> IntArg {
    if index < 8 {
        IntArg::Reg(Gpr(index as u8))
    } else {
        IntArg::Stack(8 * (index as u64 - 8))
    }
}

/// Scalar float and double arguments use v0-v7, one register each.
pub const fn simd_arg(index: u8) -> Option<VecReg> {
    if index < 8 {
        Some(VecReg(index))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_slots() {
        assert_eq!(int_arg(0), IntArg::Reg(Gpr::X0));
        assert_eq!(int_arg(7), IntArg::Reg(Gpr::X7));
        assert_eq!(int_arg(8), IntArg::Stack(0));
        assert_eq!(int_arg(9), IntArg::Stack(8));
        assert_eq!(simd_arg(7), Some(VecReg::V7));
        assert_eq!(simd_arg(8), None);
    }
}
