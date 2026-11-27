//! Width-specific VK_KHR_shader_fma contracts, independent of float modes.

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FmaFeatures {
    pub float16: bool,
    pub float32: bool,
}

impl FmaFeatures {
    pub fn contains(self, required: Self) -> bool {
        (!required.float16 || self.float16) && (!required.float32 || self.float32)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            float16: self.float16 || other.float16,
            float32: self.float32 || other.float32,
        }
    }

    pub fn bits(self) -> u32 {
        u32::from(self.float16) | (u32::from(self.float32) << 1)
    }

    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits & !3 == 0).then_some(Self {
            float16: bits & 1 != 0,
            float32: bits & 2 != 0,
        })
    }
}
