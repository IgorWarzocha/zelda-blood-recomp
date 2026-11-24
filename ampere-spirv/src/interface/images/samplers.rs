//! The guest's raw border words take their numeric kind from each sampled image.
use super::*;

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
