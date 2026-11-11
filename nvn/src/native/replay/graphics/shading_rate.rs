//! NVN palette lookup stays on the GPU; the guest image is not a KHR rate image.
use super::{Error, Executor, Runtime, state::Snapshot};
use crate::record::{AttachedTexture, BindShadingRateImage};
use vk::graphics::{self as g, api as v};

#[derive(Clone, Debug)]
pub(super) struct State {
    pub image: Option<BindShadingRateImage>,
    /// Address-free binding fact retained by pipeline preparation recipes.
    pub bound: bool,
    pub palettes: [u64; 16],
    pub viewport: bool,
}
impl Default for State {
    fn default() -> Self {
        Self {
            image: None,
            bound: false,
            palettes: [0x5555_5555_5555_5555; 16],
            viewport: false,
        }
    }
}
impl State {
    pub(super) fn native(
        &self,
        shader_selected: bool,
    ) -> Result<(g::ShadingRateState, [u32; 16]), Error> {
        if !self.bound {
            return Ok((Default::default(), [0; 16]));
        }
        let mut table = [[0; 16]; 16];
        for (row, rates) in table.iter_mut().enumerate() {
            let palette = self.palettes[if self.viewport || !shader_selected {
                0
            } else {
                row
            }];
            for (column, rate) in rates.iter_mut().enumerate() {
                let nvn = (palette >> (column * 4)) & 15;
                *rate = match nvn {
                    5 => 0,
                    6 => 4,
                    7 => 1,
                    8 => 5,
                    9 => 9,
                    10 => 6,
                    11 => 10,
                    _ => {
                        return Err(Error::Unsupported(format!(
                            "NVN shading-rate palette {row} entry {column} rate {nvn} needs zero/supersample invocations, not KHR coarse shading"
                        )));
                    }
                };
            }
        }
        if table.iter().all(|row| *row == table[0]) {
            return Ok((Default::default(), table[0]));
        }
        // KHR combines primitive and image rates componentwise. Factor the
        // complete table, not just observed indices or a guessed selector. For
        // MIN the tight factors are row/column maxima; MAX is its dual.
        for minimum in [true, false] {
            let mut primitive = [if minimum { 0 } else { 10 }; 16];
            let mut attachment = primitive;
            for row in 0..16 {
                for column in 0..16 {
                    primitive[row] = combine(primitive[row], table[row][column], !minimum);
                    attachment[column] = combine(attachment[column], table[row][column], !minimum);
                }
            }
            if (0..16).all(|r| {
                (0..16).all(|c| combine(primitive[r], attachment[c], minimum) == table[r][c])
            }) {
                return Ok((
                    g::ShadingRateState {
                        primitive_rates: primitive,
                        combiner: if minimum {
                            v::FragmentShadingRateCombinerOpKHR::MIN
                        } else {
                            v::FragmentShadingRateCombinerOpKHR::MAX
                        },
                    },
                    attachment,
                ));
            }
        }
        Err(Error::Unsupported(format!(
            "NVN shading-rate palettes cannot be factored exactly into native KHR primitive/image MIN or MAX: {:016x?}",
            self.palettes
        )))
    }
}

fn combine(a: u32, b: u32, minimum: bool) -> u32 {
    let component = |a: u32, b: u32| if minimum { a.min(b) } else { a.max(b) };
    (component(a >> 2, b >> 2) << 2) | component(a & 3, b & 3)
}

/// No VPRS output means selector zero, not an arbitrary primitive palette.
/// The compiler preserves native selector outputs, so this is a code fact.
pub(super) fn shader_selected<'a>(
    shaders: impl Iterator<Item = &'a shader::TranslatedShader>,
) -> bool {
    let Some(shader) = shaders
        .filter_map(|s| match s.stage {
            shader::Stage::Mesh => Some((3, s)),
            shader::Stage::Geometry => Some((2, s)),
            shader::Stage::Vertex => Some((1, s)),
            _ => None,
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, s)| s)
    else {
        return false;
    };
    let mut at = 5;
    while let Some(&word) = shader.spirv.get(at) {
        let n = (word >> 16) as usize;
        if n == 0 || at + n > shader.spirv.len() {
            return false;
        }
        match word & 0xffff {
            71 if n == 4 && shader.spirv[at + 2] == 11 && shader.spirv[at + 3] == 4432 => {
                return true;
            }
            72 if n == 5 && shader.spirv[at + 3] == 11 && shader.spirv[at + 4] == 4432 => {
                return true;
            }
            _ => {}
        }
        at += n;
    }
    false
}

impl Executor {
    pub(super) fn graphics_shading_rate(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        shaders: &super::shaders::Shaders,
    ) -> Result<Option<g::ShadingRateImage>, Error> {
        let Some(image) = state.shading_rate.image else {
            return Ok(None);
        };
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "nvn: native shading-rate conversion uses NVIDIA 16x16 source cells; NVN-specific geometry still requires real-game validation"
            );
        }
        let selected = shader_selected(shaders.stages.iter().map(|s| &*s.shader));
        let (native, rates) = state.shading_rate.native(selected)?;
        static MODES: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
        let mode = if state.shading_rate.viewport {
            1
        } else if selected {
            2
        } else {
            4
        };
        if MODES.fetch_or(mode, std::sync::atomic::Ordering::Relaxed) & mode == 0 {
            eprintln!(
                "nvn: native shading-rate palette mode={} combiner={:?} primitive={:?} image={rates:?}",
                if state.shading_rate.viewport {
                    "viewport-zero"
                } else if selected {
                    "shader-VPRS"
                } else {
                    "default-selector-zero"
                },
                native.combiner,
                native.primitive_rates
            );
        }
        runtime.pending_texture_write(image.texture.value())?;
        let mut attached = super::super::textures::attachment_write(AttachedTexture {
            serial: image.texture,
            view: image.view,
        });
        let view_desc = attached.view.as_mut().ok_or(Error::Argument)?;
        // Rate image lookup is unsigned scalar data, not a swizzled sampler.
        view_desc.set_swizzle = true;
        view_desc.swizzle = [2, 3, 4, 5];
        view_desc.set_target = true;
        view_desc.target = 1;
        let (view, format, _) = self.resolve_texture_view(runtime, attached, false, false)?;
        if format != v::Format::R8_UINT {
            return Err(Error::Unsupported(format!(
                "NVN shading-rate image must be R8_UINT, got {format:?}"
            )));
        }
        Ok(Some(g::ShadingRateImage {
            view,
            rates,
            flip_y: !self.window_origin_upper,
        }))
    }
}
