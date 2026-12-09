//! Convert retained NVN state to Vulkan raster and attachment state.
use super::{
    BootFault, fault,
    graphics::GraphicsRead,
    state_objects::{BLEND, COLOR, DEPTH, POLYGON},
};
use nvn::abi as vk;

pub(super) fn topology(primitive: u64) -> Result<vk::PrimitiveTopology, BootFault> {
    use vk::PrimitiveTopology as T;
    Ok(match primitive as u32 {
        0 => T::POINT_LIST,
        1 => T::LINE_LIST,
        3 => T::LINE_STRIP,
        4 => T::TRIANGLE_LIST,
        5 => T::TRIANGLE_STRIP,
        6 => T::TRIANGLE_FAN,
        10 => T::LINE_LIST_WITH_ADJACENCY,
        11 => T::LINE_STRIP_WITH_ADJACENCY,
        12 => T::TRIANGLE_LIST_WITH_ADJACENCY,
        13 => T::TRIANGLE_STRIP_WITH_ADJACENCY,
        14 => T::PATCH_LIST,
        _ => {
            return Err(fault((
                "NVN primitive requires topology lowering",
                primitive,
            )));
        }
    })
}

pub(super) fn index(kind: u64) -> Result<(vk::IndexType, u64), BootFault> {
    Ok(match kind as u32 {
        0 => (vk::IndexType::UINT8_EXT, 1),
        1 => (vk::IndexType::UINT16, 2),
        2 => (vk::IndexType::UINT32, 4),
        _ => return Err(fault(("invalid NVN index format", kind))),
    })
}

pub(super) fn viewport_and_scissor(
    graphics: &dyn GraphicsRead,
    extent: [u32; 2],
    upper_left: bool,
) -> Result<(vk::Viewport, vk::Rect2D), BootFault> {
    let [x, y, width, height] =
        graphics
            .viewport()
            .unwrap_or([0., 0., extent[0] as f32, extent[1] as f32]);
    let [near, far] = graphics.depth_range().unwrap_or([0., 1.]);
    if ![x, y, width, height, near, far]
        .into_iter()
        .all(f32::is_finite)
        || width <= 0.
        || height <= 0.
    {
        return Err(fault("invalid NVN viewport or depth range"));
    }
    let viewport = vk::Viewport {
        x,
        y: if upper_left {
            y + height
        } else {
            extent[1] as f32 - y
        },
        width,
        height: -height,
        min_depth: near,
        max_depth: far,
    };
    Ok((viewport, scissor(graphics, extent, upper_left)?))
}

pub(super) fn scissor(
    graphics: &dyn GraphicsRead,
    [width, height]: [u32; 2],
    upper_left: bool,
) -> Result<vk::Rect2D, BootFault> {
    let [max_x, max_y] = [i64::from(width), i64::from(height)];
    let [x, y, w, h] = graphics
        .scissor()
        .map(|r| r.map(i64::from))
        .unwrap_or([0, 0, max_x, max_y]);
    let y = if upper_left { y } else { max_y - y - h };
    let x0 = x.clamp(0, max_x);
    let y0 = y.clamp(0, max_y);
    let x1 = (x + w).clamp(x0, max_x);
    let y1 = (y + h).clamp(y0, max_y);
    Ok(vk::Rect2D {
        offset: vk::Offset2D {
            x: i32::try_from(x0).map_err(fault)?,
            y: i32::try_from(y0).map_err(fault)?,
        },
        extent: vk::Extent2D {
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        },
    })
}

pub(super) fn topology_class(
    topology: vk::PrimitiveTopology,
    unrestricted: bool,
) -> vk::PrimitiveTopology {
    use vk::PrimitiveTopology as T;
    if topology == T::PATCH_LIST {
        return T::PATCH_LIST;
    }
    if unrestricted {
        return T::TRIANGLE_LIST;
    }
    match topology {
        T::POINT_LIST => T::POINT_LIST,
        T::LINE_LIST
        | T::LINE_STRIP
        | T::LINE_LIST_WITH_ADJACENCY
        | T::LINE_STRIP_WITH_ADJACENCY => T::LINE_LIST,
        _ => T::TRIANGLE_LIST,
    }
}

/// Current operands of the Core 1.3 EDS1/2 + EDS3 dynamic graphics declaration.
#[allow(clippy::too_many_arguments)]
pub(super) fn values(
    state: &dyn GraphicsRead,
    topology: vk::PrimitiveTopology,
    raster_topology: vk::PrimitiveTopology,
    restart: bool,
    samples: vk::SampleCountFlags,
    color_formats: &[vk::Format],
    fragment_mask: u32,
    depth_format: vk::Format,
    stencil_format: vk::Format,
    provoking_vertex_last: bool,
    negative_one_to_one: bool,
    rate_op: vk::FragmentShadingRateCombinerOpKHR,
) -> Result<nvn::RasterValues, BootFault> {
    let polygon = state.polygon().unwrap_or(POLYGON);
    let mode = (polygon >> 3) & 3;
    if mode > 2 {
        return Err(fault("invalid NVN polygon mode"));
    }
    let bias_mode = match raster_topology {
        vk::PrimitiveTopology::POINT_LIST => 1,
        vk::PrimitiveTopology::LINE_LIST
        | vk::PrimitiveTopology::LINE_STRIP
        | vk::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY
        | vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY => 2,
        _ => 1 << mode,
    };
    let polygon_mode = vk::PolygonMode::from_raw(2 - mode as i32);
    let cull_mode = vk::CullModeFlags::from_raw(polygon & 3);
    let front_face = if polygon & 4 != 0 {
        vk::FrontFace::COUNTER_CLOCKWISE
    } else {
        vk::FrontFace::CLOCKWISE
    };
    let depth_bias_enable = ((polygon >> 5) & bias_mode) != 0;

    let depth = state.depth().unwrap_or(DEPTH);
    let depth_test = depth & 1 != 0 && depth_format != vk::Format::UNDEFINED;
    let depth_write = depth & 2 != 0 && depth_format != vk::Format::UNDEFINED;
    let depth_compare = compare((depth >> 2) & 15)?;
    let stencil_test = depth & 64 != 0 && stencil_format != vk::Format::UNDEFINED;
    let mut stencil_compare_mask = [u32::MAX; 2];
    let mut stencil_write_mask = [u32::MAX; 2];
    let mut stencil_reference = [0u32; 2];
    let mut stencil_ops = [[0u8; 4]; 2];
    for face in 0..2 {
        let offset = 15 + face * 12;
        let [cmp_mask, wr_mask, reference] = state.stencil(face);
        stencil_compare_mask[face] = cmp_mask.unwrap_or(u32::MAX);
        stencil_write_mask[face] = wr_mask.unwrap_or(u32::MAX);
        stencil_reference[face] = reference.unwrap_or(0);
        stencil_ops[face] = nvn::RasterValues::encode_stencil_ops(
            stencil_op((depth >> offset) & 15)?,
            stencil_op((depth >> (offset + 4)) & 15)?,
            stencil_op((depth >> (offset + 8)) & 15)?,
            compare((depth >> (7 + face * 4)) & 15)?,
        );
    }

    let bounds = state
        .depth_bounds()
        .flatten()
        .filter(|_| depth_format != vk::Format::UNDEFINED)
        .map(|bounds| bounds.map(f32::from_bits));

    let color = state.color().unwrap_or(COLOR);
    let channel_mask = state.channel_mask().unwrap_or(u32::MAX);
    let logic_op_raw = (color >> 8) & 15;
    let logic_op_enable = logic_op_raw != 3;
    let logic_op = vk::LogicOp::from_raw(logic_op_raw as i32);
    let default_eq = nvn::RasterValues::encode_blend_equation(
        vk::BlendFactor::ONE,
        vk::BlendFactor::ZERO,
        vk::BlendOp::ADD,
        vk::BlendFactor::ONE,
        vk::BlendFactor::ZERO,
        vk::BlendOp::ADD,
    );
    let mut color_blend_enable = 0u8;
    let mut color_write_masks = [0u8; 8];
    let mut color_blend_equations = [default_eq; 8];
    for (i, &format) in color_formats.iter().enumerate().take(8) {
        let enabled = color & (1 << i) != 0;
        if enabled {
            color_blend_enable |= 1 << i;
        }
        let packed = blend_equation(enabled, state.blend(i).unwrap_or(BLEND));
        color_blend_equations[i] = nvn::RasterValues::encode_blend_equation(
            factor((packed >> 3) & 127)?,
            factor((packed >> 10) & 127)?,
            equation((packed >> 31) & 7)?,
            factor((packed >> 17) & 127)?,
            factor((packed >> 24) & 127)?,
            equation((packed >> 34) & 7)?,
        );
        color_write_masks[i] = if format == vk::Format::UNDEFINED {
            0
        } else {
            (((channel_mask >> (i * 4)) & 15) & ((fragment_mask >> (i * 4)) & 15)) as u8
        };
    }

    Ok(nvn::RasterValues::new(
        state.line_width().unwrap_or(1.),
        state.depth_bias().unwrap_or_default(),
        depth_bias_enable,
        state.blend_color().unwrap_or_default(),
        stencil_compare_mask,
        stencil_write_mask,
        stencil_reference,
        stencil_ops,
        bounds,
        cull_mode,
        front_face,
        polygon_mode,
        topology,
        restart,
        depth_test,
        depth_write,
        depth_compare,
        stencil_test,
        state.raster_discard().unwrap_or(false),
        state.depth_clamp().unwrap_or(false),
        provoking_vertex_last,
        negative_one_to_one,
        samples,
        state.sample_mask().unwrap_or(u32::MAX),
        state.alpha_to_coverage().unwrap_or(false),
        logic_op_enable,
        logic_op,
        color_blend_enable,
        color_write_masks,
        color_blend_equations,
        rate_op,
    ))
}

pub(super) fn raster(
    state: &dyn GraphicsRead,
    topology: vk::PrimitiveTopology,
    provoking_vertex_last: bool,
) -> Result<nvn::graphics::RasterState, BootFault> {
    let polygon = state.polygon().unwrap_or(POLYGON);
    let mode = (polygon >> 3) & 3;
    if mode > 2 {
        return Err(fault("invalid NVN polygon mode"));
    }
    let bias_mode = match topology {
        vk::PrimitiveTopology::POINT_LIST => 1,
        vk::PrimitiveTopology::LINE_LIST
        | vk::PrimitiveTopology::LINE_STRIP
        | vk::PrimitiveTopology::LINE_LIST_WITH_ADJACENCY
        | vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY => 2,
        _ => 1 << mode,
    };
    Ok(nvn::graphics::RasterState {
        polygon: vk::PolygonMode::from_raw(2 - mode as i32),
        cull: vk::CullModeFlags::from_raw(polygon & 3),
        front: if polygon & 4 != 0 {
            vk::FrontFace::COUNTER_CLOCKWISE
        } else {
            vk::FrontFace::CLOCKWISE
        },
        depth_clamp: state.depth_clamp().unwrap_or(false),
        discard: state.raster_discard().unwrap_or(false),
        depth_bias: ((polygon >> 5) & bias_mode != 0)
            .then_some(state.depth_bias().unwrap_or([0.; 3])),
        line_width: state.line_width().unwrap_or(1.),
        provoking_vertex_last,
    })
}

pub(super) fn depth(
    state: &dyn GraphicsRead,
    depth_format: vk::Format,
    stencil_format: vk::Format,
) -> Result<nvn::graphics::DepthState, BootFault> {
    let depth = state.depth().unwrap_or(DEPTH);
    let stencil = |face: usize| -> Result<vk::StencilOpState, BootFault> {
        let offset = 15 + face * 12;
        let [compare_mask, write_mask, reference] = state.stencil(face);
        Ok(vk::StencilOpState::default()
            .compare_op(compare((depth >> (7 + face * 4)) & 15)?)
            .fail_op(stencil_op((depth >> offset) & 15)?)
            .pass_op(stencil_op((depth >> (offset + 4)) & 15)?)
            .depth_fail_op(stencil_op((depth >> (offset + 8)) & 15)?)
            .compare_mask(compare_mask.unwrap_or(u32::MAX))
            .write_mask(write_mask.unwrap_or(u32::MAX))
            .reference(reference.unwrap_or(0)))
    };
    Ok(nvn::graphics::DepthState {
        test: depth & 1 != 0 && depth_format != vk::Format::UNDEFINED,
        write: depth & 2 != 0 && depth_format != vk::Format::UNDEFINED,
        compare: compare((depth >> 2) & 15)?,
        stencil: depth & 64 != 0 && stencil_format != vk::Format::UNDEFINED,
        front: stencil(0)?,
        back: stencil(1)?,
    })
}

pub(super) fn output(
    state: &dyn GraphicsRead,
    formats: &[vk::Format],
    writes: &[u32],
) -> Result<(Vec<nvn::graphics::ColorState>, Option<vk::LogicOp>), BootFault> {
    let color = state.color().unwrap_or(COLOR);
    let mask = state.channel_mask().unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(formats.len());
    for (i, &format) in formats.iter().enumerate() {
        let enabled = color & (1 << i) != 0;
        let packed = blend_equation(enabled, state.blend(i).unwrap_or(BLEND));
        let write = if format == vk::Format::UNDEFINED {
            0
        } else {
            (mask >> (i * 4) & 15) & writes.get(i).copied().unwrap_or(0)
        };
        out.push(nvn::graphics::ColorState {
            format,
            blend: vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(enabled)
                .src_color_blend_factor(factor((packed >> 3) & 127)?)
                .dst_color_blend_factor(factor((packed >> 10) & 127)?)
                .src_alpha_blend_factor(factor((packed >> 17) & 127)?)
                .dst_alpha_blend_factor(factor((packed >> 24) & 127)?)
                .color_blend_op(equation((packed >> 31) & 7)?)
                .alpha_blend_op(equation((packed >> 34) & 7)?)
                .color_write_mask(vk::ColorComponentFlags::from_raw(write)),
        });
    }
    let logic = (color >> 8) & 15;
    Ok((
        out,
        (logic != 3).then(|| vk::LogicOp::from_raw(logic as i32)),
    ))
}

/// Vulkan ignores the factors and equations when attachment blending is off.
/// Use the same valid representative in the baked state and its cache key.
pub(super) fn blend_equation(enabled: bool, packed: u64) -> u64 {
    if enabled { packed & !7 } else { BLEND }
}

fn compare(value: u64) -> Result<vk::CompareOp, BootFault> {
    if !(1..=8).contains(&value) {
        return Err(fault(("invalid NVN compare operation", value)));
    }
    Ok(vk::CompareOp::from_raw(value as i32 - 1))
}

fn stencil_op(value: u64) -> Result<vk::StencilOp, BootFault> {
    if !(1..=8).contains(&value) {
        return Err(fault(("invalid NVN stencil operation", value)));
    }
    Ok(vk::StencilOp::from_raw(value as i32 - 1))
}

fn factor(value: u64) -> Result<vk::BlendFactor, BootFault> {
    use vk::BlendFactor as F;
    Ok(match value {
        1 => F::ZERO,
        2 => F::ONE,
        3 => F::SRC_COLOR,
        4 => F::ONE_MINUS_SRC_COLOR,
        5 => F::SRC_ALPHA,
        6 => F::ONE_MINUS_SRC_ALPHA,
        7 => F::DST_ALPHA,
        8 => F::ONE_MINUS_DST_ALPHA,
        9 => F::DST_COLOR,
        10 => F::ONE_MINUS_DST_COLOR,
        11 => F::SRC_ALPHA_SATURATE,
        97 => F::CONSTANT_COLOR,
        98 => F::ONE_MINUS_CONSTANT_COLOR,
        99 => F::CONSTANT_ALPHA,
        100 => F::ONE_MINUS_CONSTANT_ALPHA,
        _ => return Err(fault(("unsupported NVN blend factor", value))),
    })
}

fn equation(value: u64) -> Result<vk::BlendOp, BootFault> {
    use vk::BlendOp as B;
    Ok(match value {
        1 => B::ADD,
        2 => B::SUBTRACT,
        3 => B::REVERSE_SUBTRACT,
        4 => B::MIN,
        5 => B::MAX,
        _ => return Err(fault(("invalid NVN blend equation", value))),
    })
}
