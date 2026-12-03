//! Native image-use eligibility and the typed descriptor specialization contract.
use super::{GlobalRoot, Scalar, ScalarExpr};
use std::sync::Arc;

mod canonical;
pub use canonical::{CanonicalSampledDomain, CanonicalSampledLayout};
mod generic;
pub use generic::{GenericImageRejection, SingleSampledImage};
mod runtime;
pub use runtime::{ImageMapGroup, ImageMapSlice, MAX_RUNTIME_SAMPLER_COUNT, RUNTIME_SAMPLED_COUNT};

/// Compatible extension of the 16-byte handle-map record. Exact sampler
/// tables ignore this word; runtime-map policy is explicit in the compiled
/// specialization and compiler identity. Root table layout is unchanged.
pub const SAMPLER_POLICY_MAP_WORD: u32 = 3;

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
    /// Ordinary noncomparison TEX with a uniform register handle, in the
    /// unsigned 2D/2D-array domain. The source does not select the live type.
    pub const fn supports_canonical_uint(self) -> bool {
        self.opcode == 0xf60 && matches!(self.dimension, 1 | 5) && !self.comparison
    }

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
    /// Runtime sampler policy, zero for image entries.
    pub sampler_policy: u32,
}

impl ImageMapEntry {
    pub fn words(self) -> [u32; 4] {
        [
            self.guest_handle,
            self.binding,
            self.element,
            self.sampler_policy,
        ]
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

impl ImageBinding {
    pub(crate) fn typed_storage_image(&self) -> Option<rspirv2::core::operands::ImageFormat> {
        use rspirv2::core::operands::ImageFormat;
        if self.kind != ImageKind::Storage {
            return None;
        }
        // These formats were already declared even outside the singleton
        // optimization (notably R32ui surface atomics).
        match self.format {
            98 => return Some(ImageFormat::R32ui),
            99 => return Some(ImageFormat::R32i),
            _ => {}
        }
        if self.shape == ImageShape::D2
            && self.count == 1
            && !self.arrayed
            && !self.multisampled
            && !self.depth
            && self.texel_swizzle == [2, 3, 4, 5]
        {
            use super::ACCESS_WRITE as W;
            match (self.access, self.component, self.format) {
                (W, Scalar::Float, 37) => Some(ImageFormat::Rgba8),
                (W, Scalar::Float, 64) => Some(ImageFormat::Rgb10A2),
                (W, Scalar::Float, 122) => Some(ImageFormat::R11fG11fB10f),
                (W, Scalar::Uint, 81) => Some(ImageFormat::Rg16ui),
                _ => None,
            }
        } else {
            None
        }
    }

    /// Access directions requiring a formatless SPIR-V declaration. The
    /// declaration's format is not the selected VkImageView format.
    pub fn formatless_storage_access(&self) -> u32 {
        if self.kind == ImageKind::Storage && self.typed_storage_image().is_none() {
            self.access & (super::ACCESS_READ | super::ACCESS_WRITE)
        } else {
            0
        }
    }

    /// Matches the capability emitted for this storage declaration.
    pub fn requires_extended_storage_formats(&self) -> bool {
        use rspirv2::core::operands::ImageFormat;
        matches!(
            self.typed_storage_image(),
            Some(ImageFormat::Rgb10A2 | ImageFormat::R11fG11fB10f | ImageFormat::Rg16ui)
        )
    }
}

/// Sampled images and samplers are separate descriptors. A dynamic native
/// handle selects texture20 and sampler12 independently, never a Cartesian
/// product of combined descriptors. Binding stage*256+255 is reserved here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SamplerBinding {
    pub binding: u32,
    pub count: u32,
    /// Raw NVN S/T/R wrap modes in descriptor-element order. An empty vector
    /// explicitly selects the singleton runtime-map policy ABI; compilation
    /// validates its complete source-derived image/sampler schema.
    pub address_modes: Vec<[u8; 3]>,
}

impl SamplerBinding {
    pub fn runtime_map_policy(stage: crate::Stage, count: u32) -> Self {
        Self {
            binding: stage.native_index() as u32 * super::IMAGE_BINDING_STRIDE + 255,
            count,
            address_modes: Vec::new(),
        }
    }

    pub fn uses_runtime_map_policy(&self) -> bool {
        self.address_modes.is_empty()
    }

    pub fn valid_policy(&self) -> bool {
        self.count != 0
            && if self.uses_runtime_map_policy() {
                self.binding % super::IMAGE_BINDING_STRIDE == 255
            } else {
                self.address_modes.len() == self.count as usize
                    && self.address_modes.iter().flatten().all(|&mode| mode <= 7)
            }
    }

    pub fn encode_policy(modes: [u8; 3]) -> u32 {
        let raw = u32::from(modes[0]) | (u32::from(modes[1]) << 3) | (u32::from(modes[2]) << 6);
        modes.iter().enumerate().fold(raw, |bits, (axis, &mode)| {
            bits | (u32::from(matches!(mode, 0 | 2)) << (16 + axis))
                | (u32::from(mode == 4) << (20 + axis))
        })
    }
}

// Register-handle producers are source facts, never queued-value authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImageHandleValue {
    /// A complete value domain, which may vary between invocations. Runtime
    /// resolves a bounded candidate set from the current queued inputs.
    Scalar(ScalarExpr),
    /// Complete may-producers across source control flow. Runtime must resolve
    /// every candidate through its actual queued owner or keep the handle opaque.
    Loaded(Arc<[ImageHandleLoad]>),
}

impl ImageHandleValue {
    pub fn loads(&self) -> &[ImageHandleLoad] {
        match self {
            Self::Loaded(cases) => cases,
            Self::Scalar(_) => &[],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHandleLoad {
    pub root: GlobalRoot,
    /// Original loaded register word within the full load.
    pub word_offset: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHandleSource {
    /// Original image instruction; register names alone do not identify values.
    pub instruction: u32,
    pub value: ImageHandleValue,
}

/// The guest's raw border words take their numeric kind from each sampled image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SamplerNumeric {
    Float = 0,
    Integer = 1,
    Mixed = 2,
}

impl SamplerNumeric {
    pub fn for_images<'a>(images: impl IntoIterator<Item = &'a ImageBinding>) -> Self {
        let mask = images
            .into_iter()
            .filter(|image| {
                image.kind == ImageKind::Sampled
                    && image.shape != ImageShape::Buffer
                    && !image.multisampled
            })
            .fold(0, |mask, image| {
                mask | if image.component == Scalar::Float {
                    1
                } else {
                    2
                }
            });
        match mask {
            2 => Self::Integer,
            3 => Self::Mixed,
            _ => Self::Float,
        }
    }

    /// Interleaved physical variants. Directory ordinals remain guest samplers.
    pub fn variants(self) -> &'static [bool] {
        match self {
            Self::Float => &[false],
            Self::Integer => &[true],
            Self::Mixed => &[false, true],
        }
    }

    pub fn physical_count(self, logical: u32) -> u32 {
        logical.saturating_mul(self.variants().len() as u32)
    }
}
