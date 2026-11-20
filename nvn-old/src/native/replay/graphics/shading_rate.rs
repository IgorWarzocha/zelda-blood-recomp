//! NVN palette lookup stays on the GPU; the guest image is not a KHR rate image.
use super::{Error, Executor, state::Snapshot};
use crate::native::DeviceSession;
use crate::record::{AttachedTexture, BindShadingRateImage};
use std::sync::{Arc, OnceLock};
use vk::graphics::{self as g, api as v};

pub(super) use g::rate_palette::{Selector, selector_words};
pub(super) type Factors = g::rate_palette::Factors;

#[derive(Clone, Copy)]
pub(super) struct Selected {
    selector: Selector,
    pub(super) native: g::ShadingRateState,
    rates: [u32; 16],
}

impl Selected {
    /// Same operation and immutable register snapshot; only the refreshed
    /// executable's selector may require a different result.
    pub(super) fn for_selector(self, state: &State, selector: Selector) -> Result<Self, Error> {
        if self.selector == selector {
            Ok(self)
        } else {
            state.select(selector)
        }
    }
}

struct Palettes {
    words: [u64; 16],
    dynamic: OnceLock<Result<Factors, Error>>,
}

impl std::fmt::Debug for Palettes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.words, f)
    }
}

impl Palettes {
    fn new(words: [u64; 16]) -> Self {
        Self {
            words,
            dynamic: OnceLock::new(),
        }
    }

    fn dynamic(&self) -> Result<Factors, Error> {
        if let Some(factors) = self.dynamic.get() {
            return factors.clone();
        }
        // Factor outside the publication cell: unrelated consumers stay
        // independent, and a racing reader needs no long-held cache lock.
        let factors = g::rate_palette::factor_table(&self.words).map_err(Error::Unsupported);
        if self.dynamic.set(factors.clone()).is_ok() {
            use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
            static BUILDS: AtomicU64 = AtomicU64::new(0);
            let n = BUILDS.fetch_add(1, Relaxed) + 1;
            if n.is_power_of_two() {
                eprintln!(
                    "nvn: retained VPRS palette factor builds={n} latest_valid={}; unchanged register owners reuse their checked result",
                    factors.is_ok(),
                );
            }
        }
        factors
    }
}

#[derive(Clone, Debug)]
pub(super) struct State {
    pub image: Option<BindShadingRateImage>,
    /// Address-free binding fact retained by pipeline preparation recipes.
    pub bound: bool,
    palettes: Arc<Palettes>,
    pub viewport: bool,
}
impl Default for State {
    fn default() -> Self {
        static DEFAULT: OnceLock<Arc<Palettes>> = OnceLock::new();
        Self {
            image: None,
            bound: false,
            palettes: DEFAULT
                .get_or_init(|| Arc::new(Palettes::new([0x5555_5555_5555_5555; 16])))
                .clone(),
            viewport: false,
        }
    }
}
impl State {
    pub(super) fn palette_words(&self) -> &[u64; 16] {
        &self.palettes.words
    }

    pub(super) fn set_palette_words(&mut self, words: [u64; 16]) {
        if self.palettes.words != words {
            self.palettes = Arc::new(Palettes::new(words));
        }
    }

    pub(super) fn patch_palettes(&mut self, patch: &[Option<u64>; 16]) {
        if !patch
            .iter()
            .zip(self.palette_words())
            .any(|(word, current)| word.is_some_and(|word| word != *current))
        {
            return;
        }
        self.set_palette_words(std::array::from_fn(|row| {
            patch[row].unwrap_or(self.palettes.words[row])
        }));
    }

    pub(super) fn select(&self, selector: Selector) -> Result<Selected, Error> {
        let (native, rates) = self.native(selector)?;
        Ok(Selected {
            selector,
            native,
            rates,
        })
    }

    pub(super) fn native(&self, selector: Selector) -> Result<Factors, Error> {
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
        if let Some(row) = selected_row {
            return Ok((
                Default::default(),
                g::rate_palette::decode_row(self.palettes.words[row], row)
                    .map_err(Error::Unsupported)?,
            ));
        }
        self.palettes.dynamic()
    }
}

impl Executor {
    pub(super) fn graphics_shading_rate_selected(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        selected: Selected,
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
        let Selected {
            selector,
            native,
            rates,
        } = selected;
        static MODES: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
        let mode = if state.shading_rate.viewport {
            1
        } else {
            match selector {
                Selector::Dynamic => 2,
                Selector::DefaultZero => 4,
                Selector::Constant(_) => 8,
            }
        };
        if MODES.fetch_or(mode, std::sync::atomic::Ordering::Relaxed) & mode == 0 {
            eprintln!(
                "nvn: native shading-rate palette mode={} selector={selector:?} combiner={:?} primitive={:?} image={rates:?}",
                if state.shading_rate.viewport {
                    "viewport-zero"
                } else {
                    match selector {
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
