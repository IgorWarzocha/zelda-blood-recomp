//! Width-specific VK_KHR_shader_fma contracts, independent of float modes.
use std::collections::HashMap;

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

/// Widths of `OpTypeFloat` and `OpTypeVector` values seen while a module is parsed.
/// F64 is deliberately absent from the native emitter's admitted contract.
#[derive(Default)]
pub(crate) struct FmaTypes(HashMap<u32, FmaFeatures>);

impl FmaTypes {
    pub fn declare(&mut self, opcode: u32, id: u32, operands: &[u32]) {
        let width = match (opcode, operands) {
            (22, [16]) => Some(FmaFeatures {
                float16: true,
                float32: false,
            }),
            (22, [32]) => Some(FmaFeatures {
                float16: false,
                float32: true,
            }),
            (23, [element, _]) => self.get(*element),
            _ => None,
        };
        if let Some(width) = width {
            self.0.insert(id, width);
        }
    }

    pub fn get(&self, ty: u32) -> Option<FmaFeatures> {
        self.0.get(&ty).copied()
    }
}
