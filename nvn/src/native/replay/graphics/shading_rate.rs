//! NVN palette lookup stays on the GPU; the guest image is not a KHR rate image.
use super::{Error, Executor, Runtime, state::Snapshot};
use crate::record::{AttachedTexture, BindShadingRateImage};
use vk::graphics::{self as g, api as v};

#[derive(Clone, Copy, Debug)]
pub(super) enum Selector {
    DefaultZero,
    Constant(u8),
    Dynamic,
}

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
        selector: Selector,
    ) -> Result<(g::ShadingRateState, [u32; 16]), Error> {
        if !self.bound {
            return Ok((Default::default(), [0; 16]));
        }
        let selected_row = if self.viewport {
            Some(0)
        } else {
            match selector {
                Selector::DefaultZero => Some(0),
                Selector::Constant(index) if index < 16 => Some(usize::from(index)),
                Selector::Constant(_) => {
                    return Err(Error::Unsupported(
                        "invalid proven VPRS palette selector".into(),
                    ));
                }
                Selector::Dynamic => None,
            }
        };
        let mut table = [[0; 16]; 16];
        for (row, rates) in table.iter_mut().enumerate() {
            let palette = self.palettes[selected_row.unwrap_or(row)];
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
        // Nonseparable palettes still admit useful coverage-preserving native
        // approximations. MAX(row minima, column minima) is always finer. Also
        // try each actual row as a MIN image factor, then choose the largest
        // safe primitive factors and grow the image factor under those limits.
        // This bounded 16-row search is not exact invocation emulation.
        let mut primitive = [10; 16];
        let mut attachment = primitive;
        for r in 0..16 {
            for c in 0..16 {
                primitive[r] = combine(primitive[r], table[r][c], true);
                attachment[c] = combine(attachment[c], table[r][c], true);
            }
        }
        let mut best = (primitive, attachment, false);
        let mut best_score = score(&table, &best)?;
        for anchor in table {
            let primitive = std::array::from_fn(|r| safe_factor(anchor.into_iter().zip(table[r])));
            let attachment = std::array::from_fn(|c| {
                safe_factor(primitive.into_iter().zip(table.map(|row| row[c])))
            });
            let candidate = (primitive, attachment, true);
            let candidate_score = score(&table, &candidate)?;
            if candidate_score > best_score {
                best = candidate;
                best_score = candidate_score;
            }
        }
        let (primitive, attachment, minimum) = best;
        let mut refined = 0;
        let mut coarse = 0;
        let mut extra = 1;
        for r in 0..16 {
            for c in 0..16 {
                let native = combine(primitive[r], attachment[c], minimum);
                refined += usize::from(native != table[r][c]);
                coarse += usize::from(native != 0);
                extra = extra.max(area(table[r][c]) / area(native));
            }
        }
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "nvn.shading_rate_fallback: nonseparable palettes use conservative finer native {} factors; first_table refined_entries={refined}/256 coarse_entries={coarse}/256 fragment_invocations_up_to={extra}x before device-rate refinement; all coverage retained, invocation frequency/derivatives/interpolation/side effects may differ; palettes={:016x?}",
                if minimum { "MIN" } else { "MAX" },
                self.palettes
            );
        }
        Ok((
            g::ShadingRateState {
                primitive_rates: primitive,
                combiner: if minimum {
                    v::FragmentShadingRateCombinerOpKHR::MIN
                } else {
                    v::FragmentShadingRateCombinerOpKHR::MAX
                },
            },
            attachment,
        ))
    }
}

fn combine(a: u32, b: u32, minimum: bool) -> u32 {
    let component = |a: u32, b: u32| if minimum { a.min(b) } else { a.max(b) };
    (component(a >> 2, b >> 2) << 2) | component(a & 3, b & 3)
}

/// Largest MIN factor satisfying min(factor, other) <= target on each axis.
fn safe_factor(pairs: impl Iterator<Item = (u32, u32)>) -> u32 {
    let (mut x, mut y) = (2, 2);
    for (other, target) in pairs {
        if other >> 2 > target >> 2 {
            x = x.min(target >> 2);
        }
        if other & 3 > target & 3 {
            y = y.min(target & 3);
        }
    }
    (x << 2) | y
}

fn area(rate: u32) -> u32 {
    1 << ((rate >> 2) + (rate & 3))
}

/// Score saved invocations against full rate; validate all 256 entries before
/// any approximate factorization can reach native pipeline specialization.
fn score(table: &[[u32; 16]; 16], candidate: &([u32; 16], [u32; 16], bool)) -> Result<u32, Error> {
    let mut saved = 0;
    for r in 0..16 {
        for c in 0..16 {
            let rate = combine(candidate.0[r], candidate.1[c], candidate.2);
            let target = table[r][c];
            if rate >> 2 > target >> 2 || rate & 3 > target & 3 {
                return Err(Error::Unsupported(
                    "NVN conservative shading-rate factors exceeded a guest palette entry".into(),
                ));
            }
            saved += 16 - 16 / area(rate);
        }
    }
    Ok(saved)
}

/// The compiler reserves one VPRS SpecId for a proven constant selector; its
/// dynamic LUT retains multiple IDs. No output means default selector zero.
pub(super) fn shader_selected<'a>(
    shaders: impl Iterator<Item = &'a shader::TranslatedShader>,
) -> Selector {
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
        return Selector::DefaultZero;
    };
    selector_words(&shader.spirv)
}

pub(super) fn selector_words(words: &[u32]) -> Selector {
    let mut output = false;
    let mut selectors = 0u16;
    let mut at = 5;
    while let Some(&word) = words.get(at) {
        let n = (word >> 16) as usize;
        if n == 0 || at + n > words.len() {
            return Selector::Dynamic;
        }
        match word & 0xffff {
            // SPIR-V annotations precede function bodies. Source functions can
            // be large, but cannot introduce another BuiltIn or SpecId.
            54 => break,
            71 if n == 4 && words[at + 2] == 11 && words[at + 3] == 4432 => {
                output = true;
            }
            72 if n == 5 && words[at + 3] == 11 && words[at + 4] == 4432 => {
                output = true;
            }
            71 if n == 4 && words[at + 2] == 1 => {
                let id = words[at + 3];
                if (0x5652_0000..0x5652_0010).contains(&id) {
                    selectors |= 1 << (id - 0x5652_0000);
                }
            }
            _ => {}
        }
        at += n;
    }
    if !output {
        Selector::DefaultZero
    } else if selectors.count_ones() == 1 {
        Selector::Constant(selectors.trailing_zeros() as u8)
    } else {
        Selector::Dynamic
    }
}

impl Executor {
    pub(super) fn graphics_shading_rate(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        shaders: &super::shaders::Shaders,
    ) -> Result<Option<g::ShadingRateImage>, Error> {
        let selected = shader_selected(shaders.stages.iter().map(|s| &*s.shader));
        self.graphics_shading_rate_selected(runtime, state, selected)
    }

    pub(super) fn graphics_shading_rate_selected(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        selected: Selector,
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
        let (native, rates) = state.shading_rate.native(selected)?;
        static MODES: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
        let mode = if state.shading_rate.viewport {
            1
        } else {
            match selected {
                Selector::Dynamic => 2,
                Selector::DefaultZero => 4,
                Selector::Constant(_) => 8,
            }
        };
        if MODES.fetch_or(mode, std::sync::atomic::Ordering::Relaxed) & mode == 0 {
            eprintln!(
                "nvn: native shading-rate palette mode={} selector={selected:?} combiner={:?} primitive={:?} image={rates:?}",
                if state.shading_rate.viewport {
                    "viewport-zero"
                } else {
                    match selected {
                        Selector::Dynamic => "shader-VPRS",
                        Selector::DefaultZero => "default-selector-zero",
                        Selector::Constant(_) => "proven-constant-selector",
                    }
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
