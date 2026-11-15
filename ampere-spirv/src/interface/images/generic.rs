//! Source-only admission for the bounded single-handle sampled D2 ABI.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GenericImageRejection {
    NoImages,
    Storage,
    QueryOrFetch,
    Dimension,
    RegisterHandle,
    MultipleHandles,
}

/// A source recipe, not proof of any queued descriptor or resource contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SingleSampledImage {
    pub bank: u8,
    pub byte: u32,
}

impl SingleSampledImage {
    pub fn from_uses(uses: &[ImageUse]) -> Result<Self, GenericImageRejection> {
        use GenericImageRejection::*;
        let mut operand = None;
        for usage in uses {
            if usage.kind != ImageKind::Sampled {
                return Err(Storage);
            }
            if !matches!(
                usage.opcode,
                0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
            ) {
                return Err(QueryOrFetch);
            }
            if usage.dimension_hint() != Some(1) {
                return Err(Dimension);
            }
            let ImageHandle::Constant { bank, byte } = usage.handle else {
                return Err(RegisterHandle);
            };
            let current = Self { bank, byte };
            if operand.is_some_and(|previous| previous != current) {
                return Err(MultipleHandles);
            }
            operand = Some(current);
        }
        operand.ok_or(NoImages)
    }

    /// Vulkan depth sampled images have floating components. Integer depth is
    /// not a legal additional union alternative. Descriptor slots stay stable
    /// even when a source uses only comparison sampling.
    pub fn bindings(self, stage: crate::Stage, uses: &[ImageUse]) -> Vec<ImageBinding> {
        [
            (Scalar::Float, false),
            (Scalar::Sint, false),
            (Scalar::Uint, false),
            (Scalar::Float, true),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (component, depth))| {
            let mut binding = ImageBinding {
                binding: stage.native_index() as u32 * super::super::IMAGE_BINDING_STRIDE
                    + index as u32,
                count: 1,
                kind: ImageKind::Sampled,
                shape: ImageShape::D2,
                component,
                arrayed: false,
                multisampled: false,
                depth,
                format: 0,
                access: super::super::ACCESS_READ,
                instructions: Vec::new(),
                texel_swizzle: [2, 3, 4, 5],
            };
            binding.instructions = uses
                .iter()
                .filter(|usage| usage.accepts_binding(&binding))
                .map(|usage| usage.instruction)
                .collect();
            binding
        })
        .collect()
    }
}
