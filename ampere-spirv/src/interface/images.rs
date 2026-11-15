//! Native image-use eligibility and the typed descriptor specialization contract.
use super::Scalar;

mod generic;
pub use generic::{GenericImageRejection, SingleSampledImage};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageShape {
    D1,
    D2,
    D3,
    Cube,
    Buffer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageKind {
    Sampled,
    Storage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageHandle {
    /// Native descriptor offsets are constant-bank words, not heap indices.
    Constant {
        bank: u8,
        byte: u32,
    },
    Register {
        index: u8,
        uniform: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageUse {
    pub instruction: u32,
    pub opcode: u32,
    pub handle: ImageHandle,
    pub kind: ImageKind,
    /// Opcode-specific dimension bits; TXQ has no dimension operand. Use
    /// `dimension_hint` before constraining a registered descriptor's shape.
    pub dimension: u8,
    /// The instruction requests a depth-comparison sample, not an ordinary read.
    pub comparison: bool,
    pub access: u32,
}

impl ImageUse {
    pub const fn dimension_hint(self) -> Option<u8> {
        if matches!(self.opcode, 0xb6f | 0x370) {
            None
        } else {
            Some(self.dimension)
        }
    }

    /// The same eligibility gate is used before residency planning and before
    /// native descriptor selection. Rejected executed handles still fault;
    /// declaring an incompatible alternative never makes it legal to sample.
    pub fn accepts_binding(self, binding: &ImageBinding) -> bool {
        if binding.kind != self.kind {
            return false;
        }
        if !matches!(
            self.opcode,
            0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
        ) {
            return true;
        }
        if binding.multisampled || binding.shape == ImageShape::Buffer {
            return false;
        }
        let array = self.dimension == 5;
        match self.opcode {
            0xb6c | 0xf6c => binding.shape == ImageShape::D2 && binding.arrayed == array,
            0xb69 | 0xf69 | 0x36a => !binding.arrayed,
            0xb63 | 0xf63 => {
                binding.shape == ImageShape::D2
                    && binding.arrayed == array
                    && (!self.comparison || binding.depth)
            }
            _ => !self.comparison || binding.depth,
        }
    }
}

/// Typed handle directory entry (16 bytes), sorted by (binding, guest_handle).
/// A type-specialized operation selects its binding, then resolves the guest
/// handle to the actual descriptor element. Unknown executed handles fault.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageMapEntry {
    pub guest_handle: u32,
    pub binding: u32,
    pub element: u32,
}

impl ImageMapEntry {
    pub fn words(self) -> [u32; 4] {
        [self.guest_handle, self.binding, self.element, 0]
    }
}

/// A compact typed descriptor declaration, specialized from real bindings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageBinding {
    pub binding: u32,
    pub count: u32,
    pub kind: ImageKind,
    pub shape: ImageShape,
    pub component: Scalar,
    pub arrayed: bool,
    pub multisampled: bool,
    /// Physical depth aspect; ordinary samples are legal too. The guest
    /// instruction independently selects comparison (Dref) sampling.
    pub depth: bool,
    pub format: u32,
    pub access: u32,
    /// Native instruction byte offsets sharing this exact specialized type.
    pub instructions: Vec<u32>,
    /// Buffer views have no VkImageView component mapping. Selectors are NVN
    /// zero/one/R/G/B/A = 0/1/2/3/4/5; ordinary image views apply their own map.
    pub texel_swizzle: [u8; 4],
}

/// Sampled images and samplers are separate descriptors. A dynamic native
/// handle selects texture20 and sampler12 independently, never a Cartesian
/// product of combined descriptors. Binding stage*256+255 is reserved here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SamplerBinding {
    pub binding: u32,
    pub count: u32,
    /// Raw NVN S/T/R wrap modes in descriptor-element order. Unsupported
    /// executed combinations fault rather than publishing incorrect samples.
    pub address_modes: Vec<[u8; 3]>,
}
