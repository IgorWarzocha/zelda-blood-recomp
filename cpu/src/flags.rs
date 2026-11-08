//! Function-local NZCV. C: `Flags` and `CC_*` in `runtime/cpu.h`.
//!
//! Generated code keeps a definition's operands here and reads a condition from them.
//! The condition helpers themselves are unported.

/// Operands of one flag definition, plus packed NZCV for forms that are only known packed.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub a: u64,
    pub b: u64,
    pub nz: u64,
}

/// Condition code. Discriminants match `CC_EQ` .. `CC_LE` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    Cs = 2,
    Cc = 3,
    Mi = 4,
    Pl = 5,
    Vs = 6,
    Vc = 7,
    Hi = 8,
    Ls = 9,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

const _: () = {
    use std::mem::{align_of, size_of};

    assert!(size_of::<Flags>() == 24);
    assert!(align_of::<Flags>() == 8);
    assert!(Cond::Eq as i32 == 0);
    assert!(Cond::Le as i32 == 13);
};
