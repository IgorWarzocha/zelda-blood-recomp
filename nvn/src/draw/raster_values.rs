//! Invocation-owned parameters of the core 1.3 EDS1/2 and EDS3 dynamic graphics declaration.
use crate::{Error, GpuCaps, context::Context, output::Roles};
use ash::vk;
use native_vk::graphics::DynamicState3Caps;

/// Exact operand words and dynamic raster/depth/stencil/blend/msaa state.
/// Equality preserves signed zero and NaN payloads and qualifies recorded state
/// only, never an executable or a resource owner.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RasterValues {
    pub(crate) line: u32,
    pub(crate) bias: [u32; 3],
    pub(crate) blend: [u32; 4],
    pub(crate) stencil_compare_mask: [u32; 2],
    pub(crate) stencil_reference: [u32; 2],
    pub(crate) stencil_write_mask: [u32; 2],
    pub(crate) bounds: [u32; 2],
    pub(crate) sample_mask: u32,
    /// Per-face `[fail_op, pass_op, depth_fail_op, compare_op]` (front, back).
    pub(crate) stencil_ops: [[u8; 4]; 2],
    /// Per-attachment `[src_c, dst_c, op_c, src_a, dst_a, op_a]`.
    pub(crate) color_blend_equations: [[u8; 6]; 8],
    /// Per-attachment 4-bit `vk::ColorComponentFlags`.
    pub(crate) color_write_masks: [u8; 8],
    /// Bitmask of per-attachment blend enables (bits 0..8).
    pub(crate) color_blend_enable: u8,
    pub(crate) cull_mode: u8,
    pub(crate) front_face: u8,
    pub(crate) topology: u8,
    pub(crate) depth_compare: u8,
    pub(crate) polygon_mode: u8,
    pub(crate) samples: u8,
    pub(crate) depth_test: bool,
    pub(crate) depth_write: bool,
    pub(crate) depth_bounds_enable: bool,
    pub(crate) stencil_test: bool,
    pub(crate) raster_discard: bool,
    pub(crate) depth_bias_enable: bool,
    pub(crate) primitive_restart: bool,
    pub(crate) depth_clamp: bool,
    pub(crate) alpha_to_coverage: bool,
    pub(crate) logic_op_enable: bool,
    pub(crate) logic_op: u8,
    pub(crate) rate_op: u8,
    pub(crate) provoking_vertex_last: bool,
    pub(crate) negative_one_to_one: bool,
}

impl RasterValues {
    pub const fn encode_blend_equation(
        src_color: vk::BlendFactor,
        dst_color: vk::BlendFactor,
        color_op: vk::BlendOp,
        src_alpha: vk::BlendFactor,
        dst_alpha: vk::BlendFactor,
        alpha_op: vk::BlendOp,
    ) -> [u8; 6] {
        [
            src_color.as_raw() as u8,
            dst_color.as_raw() as u8,
            color_op.as_raw() as u8,
            src_alpha.as_raw() as u8,
            dst_alpha.as_raw() as u8,
            alpha_op.as_raw() as u8,
        ]
    }

    pub const fn encode_stencil_ops(
        fail: vk::StencilOp,
        pass: vk::StencilOp,
        depth_fail: vk::StencilOp,
        compare: vk::CompareOp,
    ) -> [u8; 4] {
        [
            fail.as_raw() as u8,
            pass.as_raw() as u8,
            depth_fail.as_raw() as u8,
            compare.as_raw() as u8,
        ]
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        line: f32,
        bias: [f32; 3],
        depth_bias_enable: bool,
        blend: [f32; 4],
        stencil_compare_mask: [u32; 2],
        stencil_write_mask: [u32; 2],
        stencil_reference: [u32; 2],
        stencil_ops: [[u8; 4]; 2],
        bounds: Option<[f32; 2]>,
        cull_mode: vk::CullModeFlags,
        front_face: vk::FrontFace,
        polygon_mode: vk::PolygonMode,
        topology: vk::PrimitiveTopology,
        primitive_restart: bool,
        depth_test: bool,
        depth_write: bool,
        depth_compare: vk::CompareOp,
        stencil_test: bool,
        raster_discard: bool,
        depth_clamp: bool,
        provoking_vertex_last: bool,
        negative_one_to_one: bool,
        samples: vk::SampleCountFlags,
        sample_mask: u32,
        alpha_to_coverage: bool,
        logic_op_enable: bool,
        logic_op: vk::LogicOp,
        color_blend_enable: u8,
        color_write_masks: [u8; 8],
        color_blend_equations: [[u8; 6]; 8],
        rate_op: vk::FragmentShadingRateCombinerOpKHR,
    ) -> Self {
        let (depth_bounds_enable, bounds) = match bounds {
            Some(b) => (true, b.map(f32::to_bits)),
            None => (false, [0.0f32.to_bits(), 1.0f32.to_bits()]),
        };
        Self {
            line: line.to_bits(),
            bias: if depth_bias_enable {
                bias.map(f32::to_bits)
            } else {
                [0.0f32.to_bits(); 3]
            },
            blend: blend.map(f32::to_bits),
            stencil_compare_mask,
            stencil_reference,
            stencil_write_mask,
            bounds,
            sample_mask,
            stencil_ops,
            color_blend_equations,
            color_write_masks,
            color_blend_enable,
            cull_mode: cull_mode.as_raw() as u8,
            front_face: front_face.as_raw() as u8,
            topology: topology.as_raw() as u8,
            depth_compare: depth_compare.as_raw() as u8,
            polygon_mode: polygon_mode.as_raw() as u8,
            samples: samples.as_raw() as u8,
            depth_test,
            depth_write,
            depth_bounds_enable,
            stencil_test,
            raster_discard,
            depth_bias_enable,
            primitive_restart,
            depth_clamp,
            alpha_to_coverage,
            logic_op_enable,
            logic_op: logic_op.as_raw() as u8,
            rate_op: rate_op.as_raw() as u8,
            provoking_vertex_last,
            negative_one_to_one,
        }
    }

    #[inline]
    pub fn depth_or_stencil_active(&self) -> bool {
        self.depth_test || self.depth_write || self.stencil_test || self.depth_bounds_enable
    }

    #[inline]
    pub fn color_reads_destination(&self, color_count: usize) -> bool {
        const RGB: u8 = (vk::ColorComponentFlags::R.as_raw()
            | vk::ColorComponentFlags::G.as_raw()
            | vk::ColorComponentFlags::B.as_raw()) as u8;
        self.logic_op_enable
            || (0..color_count.min(8)).any(|i| {
                (self.color_blend_enable >> i) & 1 != 0 || (self.color_write_masks[i] & RGB) != RGB
            })
    }

    #[inline]
    pub(crate) fn output_roles(&self, color_count: usize) -> Roles {
        let active = !self.raster_discard && self.sample_mask != 0;
        let mut color_mask = 0u64;
        if active {
            for i in 0..color_count.min(8) {
                if self.color_write_masks[i] != 0 {
                    color_mask |= 1u64 << i;
                }
            }
        }
        let keep = vk::StencilOp::KEEP.as_raw() as u8;
        let stencil_face = |face: usize| {
            self.stencil_write_mask[face] != 0
                && self.stencil_ops[face][..3].iter().any(|&op| op != keep)
        };
        Roles::from_parts(
            color_mask,
            color_count as u8,
            active && self.depth_test && self.depth_write,
            active && self.stencil_test && (stencil_face(0) || stencil_face(1)),
        )
    }

    #[inline]
    fn cull_mode(&self) -> vk::CullModeFlags {
        vk::CullModeFlags::from_raw(u32::from(self.cull_mode))
    }

    #[inline]
    fn front_face(&self) -> vk::FrontFace {
        vk::FrontFace::from_raw(i32::from(self.front_face))
    }

    #[inline]
    fn topology(&self) -> vk::PrimitiveTopology {
        vk::PrimitiveTopology::from_raw(i32::from(self.topology))
    }

    #[inline]
    fn depth_compare(&self) -> vk::CompareOp {
        vk::CompareOp::from_raw(i32::from(self.depth_compare))
    }

    #[inline]
    fn polygon_mode(&self) -> vk::PolygonMode {
        vk::PolygonMode::from_raw(i32::from(self.polygon_mode))
    }

    #[inline]
    fn logic_op(&self) -> vk::LogicOp {
        vk::LogicOp::from_raw(i32::from(self.logic_op))
    }

    #[inline]
    fn samples(&self) -> vk::SampleCountFlags {
        vk::SampleCountFlags::from_raw(u32::from(self.samples))
    }

    #[inline]
    fn rate_op(&self) -> vk::FragmentShadingRateCombinerOpKHR {
        vk::FragmentShadingRateCombinerOpKHR::from_raw(i32::from(self.rate_op))
    }

    #[inline]
    fn blend_equation(&self, slot: usize) -> vk::ColorBlendEquationEXT {
        let [sc, dc, oc, sa, da, oa] = self.color_blend_equations[slot];
        vk::ColorBlendEquationEXT::default()
            .src_color_blend_factor(vk::BlendFactor::from_raw(i32::from(sc)))
            .dst_color_blend_factor(vk::BlendFactor::from_raw(i32::from(dc)))
            .color_blend_op(vk::BlendOp::from_raw(i32::from(oc)))
            .src_alpha_blend_factor(vk::BlendFactor::from_raw(i32::from(sa)))
            .dst_alpha_blend_factor(vk::BlendFactor::from_raw(i32::from(da)))
            .alpha_blend_op(vk::BlendOp::from_raw(i32::from(oa)))
    }
}

/// Active dynamic-state contract for a guest graphics pipeline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RasterDeclaration {
    mesh: bool,
    eds3: DynamicState3Caps,
    dynamic_fragment_shading_rate: bool,
}

impl RasterDeclaration {
    pub(crate) fn new(
        mesh: bool,
        eds3: DynamicState3Caps,
        dynamic_fragment_shading_rate: bool,
    ) -> Self {
        Self {
            mesh,
            eds3,
            dynamic_fragment_shading_rate,
        }
    }

    pub(crate) fn check(&self, values: &RasterValues, caps: &GpuCaps) -> Result<(), Error> {
        let line = f32::from_bits(values.line);
        if !line.is_finite() || line <= 0.0 {
            return Err(Error::Invalid("invalid Vulkan line width"));
        }
        if caps.core.wide_lines == 0 && line != 1.0 {
            return Err(Error::Invalid("Vulkan wide lines not enabled"));
        }
        if values.depth_bias_enable
            && caps.core.depth_bias_clamp == 0
            && f32::from_bits(values.bias[1]) != 0.0
        {
            return Err(Error::Invalid("Vulkan depth bias clamp not enabled"));
        }
        if values.depth_bounds_enable {
            if caps.core.depth_bounds == 0 {
                return Err(Error::Invalid("Vulkan depth bounds test not enabled"));
            }
            let [min, max] = values.bounds.map(f32::from_bits);
            if !(0.0..=1.0).contains(&min) || !(0.0..=1.0).contains(&max) || min > max {
                return Err(Error::Invalid("invalid Vulkan depth bounds"));
            }
        }
        if values.depth_clamp && caps.core.depth_clamp == 0 {
            return Err(Error::Invalid("Vulkan depth clamp not enabled"));
        }
        if values.polygon_mode() != vk::PolygonMode::FILL && caps.core.fill_mode_non_solid == 0 {
            return Err(Error::Invalid("Vulkan non-solid polygon mode not enabled"));
        }
        if values.negative_one_to_one && !caps.depth_clip_control {
            return Err(Error::Invalid("Vulkan depth clip control not enabled"));
        }
        if values.provoking_vertex_last && !caps.provoking_last {
            return Err(Error::Invalid("Vulkan provoking vertex last not enabled"));
        }
        if values.logic_op_enable && caps.core.logic_op == 0 {
            return Err(Error::Invalid("Vulkan logic op not enabled"));
        }
        if !values.samples().as_raw().is_power_of_two() || values.samples().as_raw() > 64 {
            return Err(Error::Invalid("invalid Vulkan rasterization sample count"));
        }
        if !self.mesh
            && values.primitive_restart
            && !matches!(
                values.topology(),
                vk::PrimitiveTopology::LINE_STRIP
                    | vk::PrimitiveTopology::TRIANGLE_STRIP
                    | vk::PrimitiveTopology::TRIANGLE_FAN
                    | vk::PrimitiveTopology::LINE_STRIP_WITH_ADJACENCY
                    | vk::PrimitiveTopology::TRIANGLE_STRIP_WITH_ADJACENCY
            )
        {
            return Err(Error::Invalid(
                "Vulkan primitive restart requires strip or fan topology",
            ));
        }
        if self.dynamic_fragment_shading_rate {
            let op = values.rate_op();
            if op != vk::FragmentShadingRateCombinerOpKHR::KEEP {
                let rates = caps
                    .fragment_rates
                    .as_ref()
                    .ok_or(Error::Invalid("fragment shading rate not enabled"))?;
                if op != vk::FragmentShadingRateCombinerOpKHR::REPLACE
                    && (!rates.nontrivial_combiners
                        || !matches!(
                            op,
                            vk::FragmentShadingRateCombinerOpKHR::MIN
                                | vk::FragmentShadingRateCombinerOpKHR::MAX
                        ))
                {
                    return Err(Error::Invalid(
                        "unsupported dynamic fragment shading rate combiner op",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn encode(
        &self,
        values: &RasterValues,
        ctx: &Context,
        command: vk::CommandBuffer,
        color_count: usize,
        prior: Option<(&RasterValues, usize)>,
    ) {
        // The caller lends prior only from a pipeline with the exact same
        // RasterDeclaration in the current uninterrupted rendering instance.
        let device = &ctx.vk;
        let p = prior.map(|(v, _)| v);
        let prior_colors = prior.map_or(0, |(_, count)| count);
        let color_count = color_count.min(8);
        unsafe {
            // Core 1.0 scalar dynamic states
            if p.is_none_or(|p| p.line != values.line) {
                device.cmd_set_line_width(command, f32::from_bits(values.line));
            }
            if values.depth_bias_enable
                && p.is_none_or(|p| !p.depth_bias_enable || p.bias != values.bias)
            {
                let [constant, clamp, slope] = values.bias.map(f32::from_bits);
                device.cmd_set_depth_bias(command, constant, clamp, slope);
            }
            if p.is_none_or(|p| p.blend != values.blend) {
                device.cmd_set_blend_constants(command, &values.blend.map(f32::from_bits));
            }
            if values.depth_bounds_enable
                && p.is_none_or(|p| !p.depth_bounds_enable || p.bounds != values.bounds)
            {
                let [min, max] = values.bounds.map(f32::from_bits);
                device.cmd_set_depth_bounds(command, min, max);
            }
            if values.stencil_compare_mask[0] == values.stencil_compare_mask[1] {
                if p.is_none_or(|p| p.stencil_compare_mask != values.stencil_compare_mask) {
                    device.cmd_set_stencil_compare_mask(
                        command,
                        vk::StencilFaceFlags::FRONT_AND_BACK,
                        values.stencil_compare_mask[0],
                    );
                }
            } else {
                for (face, flag) in [vk::StencilFaceFlags::FRONT, vk::StencilFaceFlags::BACK]
                    .into_iter()
                    .enumerate()
                {
                    if p.is_none_or(|p| {
                        p.stencil_compare_mask[face] != values.stencil_compare_mask[face]
                    }) {
                        device.cmd_set_stencil_compare_mask(
                            command,
                            flag,
                            values.stencil_compare_mask[face],
                        );
                    }
                }
            }
            if values.stencil_reference[0] == values.stencil_reference[1] {
                if p.is_none_or(|p| p.stencil_reference != values.stencil_reference) {
                    device.cmd_set_stencil_reference(
                        command,
                        vk::StencilFaceFlags::FRONT_AND_BACK,
                        values.stencil_reference[0],
                    );
                }
            } else {
                for (face, flag) in [vk::StencilFaceFlags::FRONT, vk::StencilFaceFlags::BACK]
                    .into_iter()
                    .enumerate()
                {
                    if p.is_none_or(|p| p.stencil_reference[face] != values.stencil_reference[face])
                    {
                        device.cmd_set_stencil_reference(
                            command,
                            flag,
                            values.stencil_reference[face],
                        );
                    }
                }
            }
            if values.stencil_write_mask[0] == values.stencil_write_mask[1] {
                if p.is_none_or(|p| p.stencil_write_mask != values.stencil_write_mask) {
                    device.cmd_set_stencil_write_mask(
                        command,
                        vk::StencilFaceFlags::FRONT_AND_BACK,
                        values.stencil_write_mask[0],
                    );
                }
            } else {
                for (face, flag) in [vk::StencilFaceFlags::FRONT, vk::StencilFaceFlags::BACK]
                    .into_iter()
                    .enumerate()
                {
                    if p.is_none_or(|p| {
                        p.stencil_write_mask[face] != values.stencil_write_mask[face]
                    }) {
                        device.cmd_set_stencil_write_mask(
                            command,
                            flag,
                            values.stencil_write_mask[face],
                        );
                    }
                }
            }

            // Core 1.3 EDS1 / EDS2 dynamic states
            if p.is_none_or(|p| p.cull_mode != values.cull_mode) {
                device.cmd_set_cull_mode(command, values.cull_mode());
            }
            if p.is_none_or(|p| p.front_face != values.front_face) {
                device.cmd_set_front_face(command, values.front_face());
            }
            if !self.mesh {
                if p.is_none_or(|p| p.topology != values.topology) {
                    device.cmd_set_primitive_topology(command, values.topology());
                }
                if p.is_none_or(|p| p.primitive_restart != values.primitive_restart) {
                    device.cmd_set_primitive_restart_enable(command, values.primitive_restart);
                }
            }
            if p.is_none_or(|p| p.depth_test != values.depth_test) {
                device.cmd_set_depth_test_enable(command, values.depth_test);
            }
            if p.is_none_or(|p| p.depth_write != values.depth_write) {
                device.cmd_set_depth_write_enable(command, values.depth_write);
            }
            if p.is_none_or(|p| p.depth_compare != values.depth_compare) {
                device.cmd_set_depth_compare_op(command, values.depth_compare());
            }
            if p.is_none_or(|p| p.depth_bounds_enable != values.depth_bounds_enable) {
                device.cmd_set_depth_bounds_test_enable(command, values.depth_bounds_enable);
            }
            if p.is_none_or(|p| p.stencil_test != values.stencil_test) {
                device.cmd_set_stencil_test_enable(command, values.stencil_test);
            }
            if values.stencil_ops[0] == values.stencil_ops[1] {
                if p.is_none_or(|p| p.stencil_ops != values.stencil_ops) {
                    let [fail, pass, dfail, cmp] = values.stencil_ops[0];
                    device.cmd_set_stencil_op(
                        command,
                        vk::StencilFaceFlags::FRONT_AND_BACK,
                        vk::StencilOp::from_raw(i32::from(fail)),
                        vk::StencilOp::from_raw(i32::from(pass)),
                        vk::StencilOp::from_raw(i32::from(dfail)),
                        vk::CompareOp::from_raw(i32::from(cmp)),
                    );
                }
            } else {
                for (face, flag) in [vk::StencilFaceFlags::FRONT, vk::StencilFaceFlags::BACK]
                    .into_iter()
                    .enumerate()
                {
                    if p.is_none_or(|p| p.stencil_ops[face] != values.stencil_ops[face]) {
                        let [fail, pass, dfail, cmp] = values.stencil_ops[face];
                        device.cmd_set_stencil_op(
                            command,
                            flag,
                            vk::StencilOp::from_raw(i32::from(fail)),
                            vk::StencilOp::from_raw(i32::from(pass)),
                            vk::StencilOp::from_raw(i32::from(dfail)),
                            vk::CompareOp::from_raw(i32::from(cmp)),
                        );
                    }
                }
            }
            if p.is_none_or(|p| p.raster_discard != values.raster_discard) {
                device.cmd_set_rasterizer_discard_enable(command, values.raster_discard);
            }
            if p.is_none_or(|p| p.depth_bias_enable != values.depth_bias_enable) {
                device.cmd_set_depth_bias_enable(command, values.depth_bias_enable);
            }
            if self.eds3.logic_op
                && let Some(eds2) = ctx.renderer.extended_dynamic_state2()
                && p.is_none_or(|p| p.logic_op != values.logic_op)
            {
                eds2.cmd_set_logic_op(command, values.logic_op());
            }

            // VK_EXT_extended_dynamic_state3
            if let Some(eds3) = ctx.renderer.extended_dynamic_state3() {
                let c = self.eds3;
                if c.depth_clamp_enable && p.is_none_or(|p| p.depth_clamp != values.depth_clamp) {
                    eds3.cmd_set_depth_clamp_enable(command, values.depth_clamp);
                }
                if c.depth_clip_enable && p.is_none_or(|p| p.depth_clamp != values.depth_clamp) {
                    eds3.cmd_set_depth_clip_enable(command, !values.depth_clamp);
                }
                if c.polygon_mode && p.is_none_or(|p| p.polygon_mode != values.polygon_mode) {
                    eds3.cmd_set_polygon_mode(command, values.polygon_mode());
                }
                if c.rasterization_samples && p.is_none_or(|p| p.samples != values.samples) {
                    eds3.cmd_set_rasterization_samples(command, values.samples());
                }
                if c.sample_mask
                    && p.is_none_or(|p| {
                        p.samples != values.samples || p.sample_mask != values.sample_mask
                    })
                {
                    let samples = values.samples();
                    let words = (samples.as_raw() as usize).div_ceil(32);
                    let masks = [values.sample_mask; 2];
                    eds3.cmd_set_sample_mask(command, samples, &masks[..words]);
                }
                if c.alpha_to_coverage_enable
                    && p.is_none_or(|p| p.alpha_to_coverage != values.alpha_to_coverage)
                {
                    eds3.cmd_set_alpha_to_coverage_enable(command, values.alpha_to_coverage);
                }
                if c.alpha_to_one_enable && p.is_none() {
                    eds3.cmd_set_alpha_to_one_enable(command, false);
                }
                if c.logic_op_enable
                    && p.is_none_or(|p| p.logic_op_enable != values.logic_op_enable)
                {
                    eds3.cmd_set_logic_op_enable(command, values.logic_op_enable);
                }
                if c.dynamic_color_blend() && color_count > 0 {
                    let active_mask = ((1u16 << color_count) - 1) as u8;
                    let grown = prior_colors < color_count;
                    if grown
                        || p.is_none_or(|p| {
                            (p.color_blend_enable & active_mask)
                                != (values.color_blend_enable & active_mask)
                        })
                    {
                        let enables: [vk::Bool32; 8] = std::array::from_fn(|i| {
                            vk::Bool32::from((values.color_blend_enable >> i) & 1 != 0)
                        });
                        eds3.cmd_set_color_blend_enable(command, 0, &enables[..color_count]);
                    }
                    if grown
                        || p.is_none_or(|p| {
                            p.color_blend_equations[..color_count]
                                != values.color_blend_equations[..color_count]
                        })
                    {
                        let equations: [vk::ColorBlendEquationEXT; 8] =
                            std::array::from_fn(|i| values.blend_equation(i));
                        eds3.cmd_set_color_blend_equation(command, 0, &equations[..color_count]);
                    }
                    if grown
                        || p.is_none_or(|p| {
                            p.color_write_masks[..color_count]
                                != values.color_write_masks[..color_count]
                        })
                    {
                        let masks: [vk::ColorComponentFlags; 8] = std::array::from_fn(|i| {
                            vk::ColorComponentFlags::from_raw(u32::from(
                                values.color_write_masks[i],
                            ))
                        });
                        eds3.cmd_set_color_write_mask(command, 0, &masks[..color_count]);
                    }
                }
                if c.provoking_vertex_mode
                    && p.is_none_or(|p| p.provoking_vertex_last != values.provoking_vertex_last)
                {
                    eds3.cmd_set_provoking_vertex_mode(
                        command,
                        if values.provoking_vertex_last {
                            vk::ProvokingVertexModeEXT::LAST_VERTEX
                        } else {
                            vk::ProvokingVertexModeEXT::FIRST_VERTEX
                        },
                    );
                }
                if c.depth_clip_negative_one_to_one
                    && p.is_none_or(|p| p.negative_one_to_one != values.negative_one_to_one)
                {
                    eds3.cmd_set_depth_clip_negative_one_to_one(
                        command,
                        values.negative_one_to_one,
                    );
                }
            }

            if self.dynamic_fragment_shading_rate
                && let Some(fsr) = ctx.renderer.fragment_shading_rate()
                && p.is_none_or(|p| p.rate_op != values.rate_op)
            {
                let op = values.rate_op();
                let combiners = if op == vk::FragmentShadingRateCombinerOpKHR::KEEP {
                    [
                        vk::FragmentShadingRateCombinerOpKHR::KEEP,
                        vk::FragmentShadingRateCombinerOpKHR::KEEP,
                    ]
                } else {
                    let first = if ctx
                        .caps
                        .fragment_rates
                        .as_ref()
                        .is_some_and(|r| r.primitive)
                    {
                        vk::FragmentShadingRateCombinerOpKHR::REPLACE
                    } else {
                        vk::FragmentShadingRateCombinerOpKHR::KEEP
                    };
                    [first, op]
                };
                let size = vk::Extent2D {
                    width: 1,
                    height: 1,
                };
                (fsr.fp().cmd_set_fragment_shading_rate_khr)(command, &size, &combiners);
            }
        }
    }
}
