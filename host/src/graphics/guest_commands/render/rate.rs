//! The palette selector belongs to the last pre-raster stage. Both factors
//! are device-qualified before either the packed draw operand or image lookup.
use super::*;
use crate::graphics::guest_memory::TextureUsage;
use nvn::graphics::rate_palette::{self, Selector};

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) struct Primitive {
    pub packed: u64,
    pub op: vk::FragmentShadingRateCombinerOpKHR,
}
impl Default for Primitive {
    fn default() -> Self {
        Self {
            packed: 0,
            op: vk::FragmentShadingRateCombinerOpKHR::KEEP,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
struct Key {
    rows: [u64; 16],
    selector: Selector,
    samples: vk::SampleCountFlags,
    mask: bool,
}
#[derive(Clone, Copy, Default)]
pub(in crate::graphics::guest_commands) struct Rates {
    last: Option<(Key, Primitive, [u32; 16])>,
}
pub(super) fn selector(stages: &pipelines::StageSet<Arc<StagePacket>>) -> Selector {
    let stage = stages[3].as_ref().or(stages[0].as_ref());
    stage.map_or(Selector::DefaultZero, |s| s.rate_selector)
}
impl Rates {
    pub(super) fn prepare(
        &mut self,
        device: &nvn::Preparation,
        graphics: &dyn GraphicsRead,
        assembly: &Assembly,
        samples: vk::SampleCountFlags,
        extent: [u32; 2],
        flip_y: bool,
    ) -> Result<(Primitive, Option<nvn::RateBinding>), BootFault> {
        let Some(binding) = graphics.rate_source() else {
            return Ok((Default::default(), None));
        };
        let key = Key {
            rows: std::array::from_fn(|i| graphics.palette(i).unwrap_or(0x5555555555555555)),
            selector: if graphics.rate_viewport() == Some(true) {
                Selector::DefaultZero
            } else {
                assembly.selector
            },
            samples,
            mask: assembly.stages[1]
                .as_ref()
                .is_some_and(|s| s.artifact.program.fragment_sample_mask),
        };
        if self.last.as_ref().is_none_or(|(old, ..)| *old != key) {
            let (primitive, image) = resolve(&key, device.caps())?;
            self.last = Some((key, primitive, image));
        }
        let (_, primitive, image) = self.last.as_ref().unwrap();
        if *image == [0; 16] && primitive.packed == 0 {
            return Ok((Default::default(), None));
        }
        let view = binding
            .prepare_view(TextureUsage::Rate)?
            .realize_prepared(device)?;
        let rate = device
            .rate_binding(view, *image, extent, flip_y)
            .map_err(fault)?;
        Ok((*primitive, Some(rate)))
    }
}
fn resolve(key: &Key, caps: &nvn::GpuCaps) -> Result<(Primitive, [u32; 16]), BootFault> {
    let (state, mut image) = match key.selector {
        Selector::Dynamic => rate_palette::factor_table(&key.rows).map_err(fault)?,
        selector => {
            let row = match selector {
                Selector::Constant(n) => n as usize,
                _ => 0,
            };
            (
                Default::default(),
                rate_palette::decode_row(key.rows[row], row).map_err(fault)?,
            )
        }
    };
    let mut primitive = state.primitive_rates;
    let op = state.combiner;
    if image == [0; 16] && primitive == [0; 16] {
        return Ok((Primitive { packed: 0, op }, image));
    }
    let rates = caps
        .fragment_rates
        .as_ref()
        .ok_or_else(|| fault("GPU has no NVN coarse shading attachment"))?;
    if op != vk::FragmentShadingRateCombinerOpKHR::REPLACE && !rates.nontrivial_combiners {
        return Err(fault("GPU lacks native fragment-rate factor combiner"));
    }
    for value in primitive.iter_mut().chain(&mut image) {
        *value = rates
            .refine_for(*value, key.mask && !rates.shader_sample_mask, key.samples)
            .map_err(fault)?;
    }
    for prim in primitive {
        for att in image {
            let comp = |a: u32, b: u32| {
                if op == vk::FragmentShadingRateCombinerOpKHR::MIN {
                    a.min(b)
                } else if op == vk::FragmentShadingRateCombinerOpKHR::MAX {
                    a.max(b)
                } else {
                    b
                }
            };
            let size = vk::Extent2D {
                width: 1 << comp(prim >> 2, att >> 2),
                height: 1 << comp(prim & 3, att & 3),
            };
            if !rates.supports(size, key.samples) {
                return Err(fault(("unsupported combined NVN fragment rate", size)));
            }
        }
    }
    // refine_for returns two two-bit log2 dimensions. Pack after all device
    // checks once per changed table, never in the draw's pipeline key.
    let packed = primitive
        .iter()
        .enumerate()
        .fold(0, |bits, (i, &v)| bits | u64::from(v) << (4 * i));
    Ok((Primitive { packed, op }, image))
}
