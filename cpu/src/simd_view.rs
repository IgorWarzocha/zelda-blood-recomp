//! Lane access and the scalar views of a guest vector register.

use crate::simd::{Vf32, Vf64, Vs16, Vs32, Vs64, Vs8, Vu16, Vu32, Vu64, Vu8};
use crate::state::{reg_index, Cpu};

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
