//! Partial NVN stencil masks. A Vulkan clear replaces every stencil bit, so
//! unselected bits survive only when a covered draw replaces through the write
//! mask. This is not a guest launch: an open samples-passed query stays closed.
use crate::{
    Error, Pipeline, Recorder, TextureView,
    commands::Op,
    graphics::{DepthState, DeviceShaderStage, GraphicsRecipe, RasterState},
    pipeline::PipelineCompiler,
};
use ash::vk;
use std::sync::Arc;

pub(crate) struct StencilMask {
    pub view: TextureView,
    area: vk::Rect2D,
    layers: u32,
    value: u32,
    mask: u32,
    pipeline: Pipeline,
    depth: bool,
}

impl StencilMask {
    pub(crate) fn footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
        if self.depth {
            f.view(
                &self.view,
                Some(self.area),
                self.layers,
                vk::ImageAspectFlags::DEPTH,
                false,
                false,
            );
        }
        f.view(
            &self.view,
            Some(self.area),
            self.layers,
            vk::ImageAspectFlags::STENCIL,
            true,
            false,
        );
    }

    pub(crate) fn encode(&self, cmd: vk::CommandBuffer, gate: Option<&crate::predicate::Gate>) {
        let image = &self.view.surface().0;
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(self.view.0.handle)
            .image_layout(vk::ImageLayout::GENERAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE);
        let mut rendering = vk::RenderingInfo::default()
            .render_area(self.area)
            .layer_count(self.layers);
        if self.depth {
            rendering = rendering.depth_attachment(&attachment);
        }
        rendering = rendering.stencil_attachment(&attachment);
        let viewport = vk::Viewport {
            x: self.area.offset.x as f32,
            y: self.area.offset.y as f32,
            width: self.area.extent.width as f32,
            height: self.area.extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let device = &image.ctx.vk;
        let handle = self
            .pipeline
            .executable()
            .expect("stencil clear pipeline")
            .expect("stencil clear pipeline is installed before recording");
        unsafe {
            device.cmd_begin_rendering(cmd, &rendering);
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, handle);
            device.cmd_set_viewport(cmd, 0, &[viewport]);
            device.cmd_set_scissor(cmd, 0, &[self.area]);
            let face = vk::StencilFaceFlags::FRONT_AND_BACK;
            device.cmd_set_stencil_write_mask(cmd, face, self.mask);
            device.cmd_set_stencil_reference(cmd, face, self.value);
            let draw = || device.cmd_draw(cmd, 3, 1, 0, 0);
            if let Some(gate) = gate {
                gate.execute(cmd, draw);
            } else {
                draw();
            }
            device.cmd_end_rendering(cmd);
        }
    }
}

impl Recorder<'_> {
    /// Replace `mask` bits of stencil inside `area`. Other stencil bits and depth stay.
    ///
    /// `view` covers one array layer. The draw does not write a layer index,
    /// so `layers` must be 1.
    pub fn clear_stencil_masked(
        &mut self,
        view: &TextureView,
        area: vk::Rect2D,
        layers: u32,
        value: u32,
        mask: u32,
    ) -> Result<(), Error> {
        let image = &view.surface().0;
        if !Arc::ptr_eq(self.ctx, &image.ctx) {
            return Err(Error::WrongDevice);
        }
        let info = view.info();
        let level = info.levels.start;
        if mask == 0
            || !info.aspects.contains(vk::ImageAspectFlags::STENCIL)
            || info.levels.len() != 1
            || layers != 1
            || info.layers.len() != 1
            || !info
                .usage
                .contains(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT)
        {
            return Err(Error::Invalid("masked stencil clear subresource"));
        }
        for (offset, size, limit) in [
            (area.offset.x, area.extent.width, image.extent.width),
            (area.offset.y, area.extent.height, image.extent.height),
        ] {
            if offset < 0
                || u64::from(offset as u32) + u64::from(size) > u64::from((limit >> level).max(1))
            {
                return Err(Error::Invalid("stencil clear rectangle outside attachment"));
            }
        }
        if area.extent.width == 0 || area.extent.height == 0 {
            return Ok(());
        }
        let depth = info.aspects.contains(vk::ImageAspectFlags::DEPTH);
        let pipeline = PipelineCompiler::on(self.ctx).stencil_mask(
            if depth {
                info.format
            } else {
                vk::Format::UNDEFINED
            },
            info.format,
            vk::SampleCountFlags::from_raw(image.info.samples),
        )?;
        self.ops.push(Op::StencilMask(Arc::new(StencilMask {
            view: view.clone(),
            area,
            layers,
            value: value & 0xff,
            mask,
            pipeline,
            depth,
        })));
        Ok(())
    }
}

pub(crate) fn recipe(
    depth_format: vk::Format,
    stencil_format: vk::Format,
    face: vk::StencilOpState,
) -> GraphicsRecipe<'static> {
    GraphicsRecipe {
        vertex_bindings: &[],
        vertex_attributes: &[],
        topology: vk::PrimitiveTopology::TRIANGLE_LIST,
        primitive_restart: false,
        raster: RasterState {
            polygon: vk::PolygonMode::FILL,
            cull: vk::CullModeFlags::NONE,
            front: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_clamp: false,
            discard: false,
            depth_bias: None,
            line_width: 1.0,
            provoking_vertex_last: false,
        },
        depth: DepthState {
            test: false,
            write: false,
            compare: vk::CompareOp::ALWAYS,
            stencil: true,
            front: face,
            back: face,
        },
        depth_bounds: None,
        colors: &[],
        depth_format,
        stencil_format,
        logic_op: None,
        blend_constants: [0.0; 4],
        sample_mask: u32::MAX,
        alpha_to_coverage: false,
        negative_one_to_one: false,
    }
}

pub(crate) fn stages<'a>(vertex: &'a [u32], fragment: &'a [u32]) -> [DeviceShaderStage<'a>; 2] {
    [
        DeviceShaderStage {
            stage: vk::ShaderStageFlags::VERTEX,
            spirv: vertex,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        },
        DeviceShaderStage {
            stage: vk::ShaderStageFlags::FRAGMENT,
            spirv: fragment,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        },
    ]
}

pub(crate) fn spirv(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect()
}

pub(crate) fn shader_words() -> (Vec<u32>, Vec<u32>) {
    (
        spirv(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/stencil-clear.vert.spv"
        ))),
        spirv(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/stencil-clear.frag.spv"
        ))),
    )
}
