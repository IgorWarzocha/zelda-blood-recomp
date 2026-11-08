//! 16-byte AdvSIMD views and the opcode kinds `runtime/simd.h` dispatches on.
//!
//! Lane 0 is the low bytes. `Q = 0` clears the upper 64 bits on a read or a write.

use crate::state::{reg_index, Cpu};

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

/// `lget`. `sz` is 0 for 8-bit lanes through 3 for 64-bit lanes.
#[inline]
pub fn lane_get(value: u128, sz: u32, index: u32) -> u64 {
    let sz = sz.min(3);
    let width = 8u32 << sz;
    let shift = index.saturating_mul(width);
    if shift >= 128 {
        return 0;
    }
    let piece = (value >> shift) as u64;
    if width == 64 {
        piece
    } else {
        piece & ((1u64 << width) - 1)
    }
}

/// `lset`. Bits outside the lane are ignored.
#[inline]
pub fn lane_set(value: &mut u128, sz: u32, index: u32, bits: u64) {
    let sz = sz.min(3);
    let width = 8u32 << sz;
    let shift = index.saturating_mul(width);
    if shift >= 128 {
        return;
    }
    if width == 64 {
        if shift == 0 {
            *value = (*value & !((1u128 << 64) - 1)) | u128::from(bits);
        } else {
            *value = (*value & ((1u128 << 64) - 1)) | (u128::from(bits) << 64);
        }
        return;
    }
    let mask = (1u128 << width) - 1;
    let shift = u32::from(shift);
    *value = (*value & !(mask << shift)) | ((u128::from(bits) & mask) << shift);
}

/// `VQ`: the whole register, or only its low 64 bits when `q` is false.
#[inline]
pub fn vq_bits(value: u128, q: bool) -> u128 {
    if q {
        value
    } else {
        u128::from(value as u64)
    }
}

macro_rules! int_vec {
    ($name:ident, $lane:ty, $sz:expr, $n:expr) => {
        impl $name {
            /// Little-endian lanes, lane 0 in the low bytes.
            pub fn from_u128(value: u128) -> Self {
                let mut lanes = [0 as $lane; $n];
                for i in 0..$n {
                    lanes[i] = lane_get(value, $sz, i as u32) as $lane;
                }
                Self(lanes)
            }

            pub fn to_u128(self) -> u128 {
                let mut value = 0u128;
                for (i, lane) in self.0.into_iter().enumerate() {
                    lane_set(&mut value, $sz, i as u32, lane as u64);
                }
                value
            }
        }
    };
}

int_vec!(Vu8, u8, 0, 16);
int_vec!(Vs8, i8, 0, 16);
int_vec!(Vu16, u16, 1, 8);
int_vec!(Vs16, i16, 1, 8);
int_vec!(Vu32, u32, 2, 4);
int_vec!(Vs32, i32, 2, 4);
int_vec!(Vu64, u64, 3, 2);
int_vec!(Vs64, i64, 3, 2);

impl Vf32 {
    pub fn from_u128(value: u128) -> Self {
        let bits = Vu32::from_u128(value);
        Self(bits.0.map(f32::from_bits))
    }

    pub fn to_u128(self) -> u128 {
        Vu32::from_lanes(self.0.map(f32::to_bits)).to_u128()
    }
}

impl Vf64 {
    pub fn from_u128(value: u128) -> Self {
        let bits = Vu64::from_u128(value);
        Self([f64::from_bits(bits.0[0]), f64::from_bits(bits.0[1])])
    }

    pub fn to_u128(self) -> u128 {
        Vu64::from_lanes([self.0[0].to_bits(), self.0[1].to_bits()]).to_u128()
    }
}

impl Cpu {
    /// `VQ`.
    #[inline]
    pub fn vq(&self, n: usize, q: bool) -> u128 {
        vq_bits(self.v[n & 31], q)
    }

    /// `VW`.
    #[inline]
    pub fn vw(&mut self, n: usize, q: bool, value: u128) {
        self.v[n & 31] = vq_bits(value, q);
    }

    /// `VS8`.
    #[inline]
    pub fn vs8(&self, n: usize) -> u8 {
        lane_get(self.v[n & 31], 0, 0) as u8
    }

    #[inline]
    pub fn set_vs8(&mut self, n: usize, value: u8) {
        lane_set(&mut self.v[n & 31], 0, 0, u64::from(value));
    }

    /// `VS16`.
    #[inline]
    pub fn vs16(&self, n: usize) -> u16 {
        lane_get(self.v[n & 31], 1, 0) as u16
    }

    #[inline]
    pub fn set_vs16(&mut self, n: usize, value: u16) {
        lane_set(&mut self.v[n & 31], 1, 0, u64::from(value));
    }

    /// `VS32`.
    #[inline]
    pub fn vs32(&self, n: usize) -> u32 {
        lane_get(self.v[n & 31], 2, 0) as u32
    }

    #[inline]
    pub fn set_vs32(&mut self, n: usize, value: u32) {
        lane_set(&mut self.v[n & 31], 2, 0, u64::from(value));
    }

    /// `VS64`.
    #[inline]
    pub fn vs64(&self, n: usize) -> u64 {
        lane_get(self.v[n & 31], 3, 0)
    }

    #[inline]
    pub fn set_vs64(&mut self, n: usize, value: u64) {
        lane_set(&mut self.v[n & 31], 3, 0, value);
    }

    /// `VSF32`. A write preserves the other bits. `fp_set_s` replaces the register.
    #[inline]
    pub fn vsf32(&self, n: usize) -> f32 {
        f32::from_bits(self.vs32(n))
    }

    #[inline]
    pub fn set_vsf32(&mut self, n: usize, value: f32) {
        self.set_vs32(n, value.to_bits());
    }

    /// `VSF64`.
    #[inline]
    pub fn vsf64(&self, n: usize) -> f64 {
        f64::from_bits(self.vs64(n))
    }

    #[inline]
    pub fn set_vsf64(&mut self, n: usize, value: f64) {
        self.set_vs64(n, value.to_bits());
    }

    /// `VHI64`.
    #[inline]
    pub fn vhi64(&self, n: usize) -> u64 {
        lane_get(self.v[n & 31], 3, 1)
    }

    /// `FP_SETS`. The register becomes `value` zero-extended.
    #[inline]
    pub fn fp_set_s(&mut self, n: usize, value: f32) {
        self.v[n & 31] = u128::from(value.to_bits());
    }

    /// `FP_SETD`.
    #[inline]
    pub fn fp_set_d(&mut self, n: usize, value: f64) {
        self.v[n & 31] = u128::from(value.to_bits());
    }

    pub(crate) fn vreg(&self, index: i32) -> u128 {
        self.v[reg_index(index)]
    }

    pub(crate) fn set_vreg(&mut self, index: i32, value: u128) {
        self.v[reg_index(index)] = value;
    }
}
