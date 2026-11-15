//! Baked state identity uses integer fields and exact IEEE bits, never Debug text.
use super::*;
use native_shader::pipeline as p;

#[allow(clippy::too_many_arguments)]
pub(super) fn graphics(
    state: &Snapshot,
    primitive: i32,
    recipe: &recipe::Recipe,
    formats: &[v::Format],
    depth: v::Format,
    stencil: v::Format,
    bindings: &[v::VertexInputBindingDescription],
    attributes: &[v::VertexInputAttributeDescription],
    masks: &[u32; 8],
    shading: g::ShadingRateState,
    mesh: bool,
    options: &vk::NativePipelineOptions,
    device: p::Device,
    negative_one_to_one: bool,
) -> p::Key {
    let common = p::Common {
        blend: if device.dynamic_output {
            [0; 8]
        } else {
            state.blend
        },
        color: if device.dynamic_output {
            0
        } else {
            state.color & 0xfff
        },
        channel_mask: if device.dynamic_output {
            0
        } else {
            state.channel_mask
        },
        restart: state.restart.is_some(),
        patch_size: state.patch_size,
    };
    let baked = if device.dynamic_fixed {
        p::Baked::Dynamic(common)
    } else {
        p::Baked::Fixed(p::Fixed {
            common,
            polygon: state.polygon,
            depth: state.depth,
            sample_mask: state.sample_mask,
            alpha_to_coverage: state.alpha_to_coverage,
            line_width: state.line_width.to_bits(),
            stencil: state.stencil,
            depth_clamp: state.depth_clamp,
            discard: state.discard,
            polygon_offset: state.polygon_offset.map(f32::to_bits),
            blend_color: state.blend_color.map(f32::to_bits),
            negative_one_to_one,
        })
    };
    p::Key::Graphics(Box::new(p::Graphics {
        device,
        options: options.into(),
        stages: recipe.stages.clone(),
        declarations: recipe.declarations.clone(),
        primitive,
        formats: formats.iter().map(|f| f.as_raw()).collect(),
        depth: depth.as_raw(),
        stencil: stencil.as_raw(),
        bindings: bindings
            .iter()
            .map(|b| [b.binding, b.stride, b.input_rate.as_raw() as u32])
            .collect(),
        attributes: attributes
            .iter()
            .map(|a| [a.location, a.binding, a.format.as_raw() as u32, a.offset])
            .collect(),
        masks: *masks,
        rates: shading.primitive_rates,
        combiner: shading.combiner.as_raw(),
        mesh,
        baked,
    }))
}
