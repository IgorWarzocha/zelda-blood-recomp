//! 16-byte AdvSIMD views and the opcode kinds `runtime/simd.h` dispatches on.
//!
//! Lane 0 is the low bytes. `Q = 0` clears the upper 64 bits on a read or a write.

use crate::state::Cpu;

/// `FPCR.AHP`.
pub const FPCR_AHP: u64 = 1 << 26;
/// `FPCR.DN`. Default NaN.
pub const FPCR_DN: u64 = 1 << 25;
/// `FPCR.FZ`. Flush denormal inputs and tiny results to zero.
pub const FPCR_FZ: u64 = 1 << 24;
/// `FPCR.RMode` mask. 0 nearest, 1 toward +inf, 2 toward -inf, 3 toward zero.
pub const FPCR_RM: u64 = 3 << 22;

/// `FPCR.RMode` as 0..3.
#[inline]
pub const fn fpcr_rmode(fpcr: u64) -> u32 {
    ((fpcr >> 22) & 3) as u32
}

/// True when rounding is not round-to-nearest. `simd_directed`.
#[inline]
pub const fn simd_directed(cpu: &Cpu) -> bool {
    cpu.fpcr & FPCR_RM != 0
}

/// One 16-byte vector view. The public aliases are the C names (`vu8`, `vf32`, …).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug)]
pub struct Simd<T, const LANES: usize>(pub [T; LANES]);

impl<T, const LANES: usize> Simd<T, LANES> {
    /// Build a vector from lane 0 in the low element.
    pub const fn from_lanes(lanes: [T; LANES]) -> Self {
        Self(lanes)
    }
}

pub type Vu8 = Simd<u8, 16>;
pub type Vs8 = Simd<i8, 16>;
pub type Vu16 = Simd<u16, 8>;
pub type Vs16 = Simd<i16, 8>;
pub type Vu32 = Simd<u32, 4>;
pub type Vs32 = Simd<i32, 4>;
pub type Vu64 = Simd<u64, 2>;
pub type Vs64 = Simd<i64, 2>;
pub type Vf32 = Simd<f32, 4>;
pub type Vf64 = Simd<f64, 2>;

/// Scalar FP / AdvSIMD arithmetic kind. Discriminants match `FOP_*` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fop {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Mulx = 3,
    Nmul = 4,
    Div = 5,
    Abd = 6,
    Sqrt = 7,
    Madd = 8,
    Recps = 9,
    Rsqrts = 10,
    Max = 11,
    Min = 12,
    Maxnm = 13,
    Minnm = 14,
}

/// Unsigned-variant flag or'd into a [`Lop`] value. C: `LOP_U`.
pub const LOP_U: i32 = 256;

/// Integer AdvSIMD lane operation. Discriminants match `LOP_*` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lop {
    Sqadd = 0,
    Uqadd = 1,
    Sqsub = 2,
    Uqsub = 3,
    Suqadd = 4,
    Usqadd = 5,
    Shl = 6,
    Rshl = 7,
    Qshl = 8,
    Qrshl = 9,
    Shli = 10,
    Qshli = 11,
    Qshlui = 12,
    Shri = 13,
    Rshri = 14,
    Srai = 15,
    Rsrai = 16,
    Sri = 17,
    Sli = 18,
    Sqdmulh = 19,
    Sqrdmulh = 20,
    Pmul = 21,
    Sqabs = 22,
    Sqneg = 23,
    Abs = 24,
    Neg = 25,
    Cls = 26,
    Clz = 27,
    Cnt = 28,
    Rbit = 29,
    Urecpe = 30,
    Ursqrte = 31,
    Hadd = 32,
    Rhadd = 33,
    Hsub = 34,
    Abd = 35,
    Aba = 36,
    Addl = 37,
    Subl = 38,
    Abdl = 39,
    Abal = 40,
    Mlal = 41,
    Mlsl = 42,
    Mull = 43,
    Addw = 44,
    Subw = 45,
    Sqdmull = 46,
    Sqdmlal = 47,
    Sqdmlsl = 48,
    Pmull = 49,
    Shll = 50,
    Xtn = 51,
    Sqxtn = 52,
    Uqxtn = 53,
    Sqxtun = 54,
    Shrn = 55,
    Rshrn = 56,
    Qshrn = 57,
    Qrshrn = 58,
    Qshrun = 59,
    Qrshrun = 60,
    Addhn = 61,
    Raddhn = 62,
    Subhn = 63,
    Rsubhn = 64,
    Shlli = 65,
}

const _: () = {
    use std::mem::{align_of, size_of};

    assert!(size_of::<Vu8>() == 16 && align_of::<Vu8>() == 16);
    assert!(size_of::<Vs8>() == 16 && align_of::<Vs8>() == 16);
    assert!(size_of::<Vu16>() == 16 && align_of::<Vu16>() == 16);
    assert!(size_of::<Vs16>() == 16 && align_of::<Vs16>() == 16);
    assert!(size_of::<Vu32>() == 16 && align_of::<Vu32>() == 16);
    assert!(size_of::<Vs32>() == 16 && align_of::<Vs32>() == 16);
    assert!(size_of::<Vu64>() == 16 && align_of::<Vu64>() == 16);
    assert!(size_of::<Vs64>() == 16 && align_of::<Vs64>() == 16);
    assert!(size_of::<Vf32>() == 16 && align_of::<Vf32>() == 16);
    assert!(size_of::<Vf64>() == 16 && align_of::<Vf64>() == 16);
    assert!(Fop::Add as i32 == 0);
    assert!(Fop::Minnm as i32 == 14);
    assert!(Lop::Sqadd as i32 == 0);
    assert!(Lop::Shlli as i32 == 65);
    assert!(LOP_U == 256);
};
