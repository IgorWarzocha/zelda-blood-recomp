//! Partial NVN color masks. A Vulkan attachment clear replaces every channel, so
//! unselected channels survive only when a covered draw stores through the write
//! mask. This is not a guest launch: an open samples-passed query stays closed.
use crate::{
    Error, Pipeline, Recorder, TextureView,
    commands::Op,
    graphics::{ColorState, DepthState, DeviceShaderStage, GraphicsRecipe, RasterState},
    pipeline::{Installed, PipelineCompiler},
};
use ash::vk;
use std::{collections::BTreeMap, sync::Arc};

pub(crate) type Cache = std::sync::Mutex<BTreeMap<(i32, u32, u32), std::sync::Weak<Installed>>>;

pub(crate) struct ColorMask {
    pub view: TextureView,
    area: vk::Rect2D,
    layers: u32,
    words: [u32; 4],
    pipeline: Pipeline,
}

impl ColorMask {
    pub(crate) fn footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
        // Unselected channels stay, so the rectangle is not an overwrite.
        f.view(
            &self.view,
            Some(self.area),
            self.layers,
            vk::ImageAspectFlags::COLOR,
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
        let rendering = vk::RenderingInfo::default()
            .render_area(self.area)
            .layer_count(self.layers)
            .color_attachments(std::slice::from_ref(&attachment));
        let viewport = vk::Viewport {
            x: self.area.offset.x as f32,
            y: self.area.offset.y as f32,
            width: self.area.extent.width as f32,
            height: self.area.extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        let device = &image.ctx.vk;
        let layout = self.pipeline.0.layout;
        let handle = self
            .pipeline
            .executable()
            .expect("color clear pipeline")
            .expect("color clear pipeline is installed before recording");
        unsafe {
            device.cmd_begin_rendering(cmd, &rendering);
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, handle);
            device.cmd_set_viewport(cmd, 0, &[viewport]);
            device.cmd_set_scissor(cmd, 0, &[self.area]);
            device.cmd_push_constants(
                cmd,
                layout,
                // The layout range covers every stage of this pipeline. The
                // update must name those stages, not only the fragment reader.
                self.pipeline.0.stages,
                0,
                &self
                    .words
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect::<Vec<_>>(),
            );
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
    /// Store `mask` channels of `value` inside `area`. Other channels stay.
    ///
    /// `view` covers one array layer. The draw does not write a layer index,
    /// so `layers` must be 1.
    pub fn clear_color_masked(
        &mut self,
        view: &TextureView,
        area: vk::Rect2D,
        layers: u32,
        mask: u32,
        value: vk::ClearColorValue,
    ) -> Result<(), Error> {
        let image = &view.surface().0;
        if !Arc::ptr_eq(self.ctx, &image.ctx) {
            return Err(Error::WrongDevice);
        }
        let info = view.info();
        let level = info.levels.start;
        if !(1..0xf).contains(&mask)
            || !info.aspects.contains(vk::ImageAspectFlags::COLOR)
            || info.levels.len() != 1
            || layers != 1
            || info.layers.len() != 1
            || !info.usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        {
            return Err(Error::Invalid("masked color clear subresource"));
        }
        for (offset, size, limit) in [
            (area.offset.x, area.extent.width, image.extent.width),
            (area.offset.y, area.extent.height, image.extent.height),
        ] {
            if offset < 0
                || u64::from(offset as u32) + u64::from(size) > u64::from((limit >> level).max(1))
            {
                return Err(Error::Invalid("color clear rectangle outside attachment"));
            }
        }
        if area.extent.width == 0 || area.extent.height == 0 {
            return Ok(());
        }
        let samples = vk::SampleCountFlags::from_raw(image.info.samples);
        let pipeline = PipelineCompiler::on(self.ctx).color_mask(info.format, samples, mask)?;
        // The four words are the clear union. The format class decides the read.
        let words = unsafe { value.uint32 };
        self.ops.push(Op::ColorMask(Arc::new(ColorMask {
            view: view.clone(),
            area,
            layers,
            words,
            pipeline,
        })));
        Ok(())
    }
}

impl PipelineCompiler {
    pub(crate) fn color_mask(
        &self,
        format: vk::Format,
        samples: vk::SampleCountFlags,
        mask: u32,
    ) -> Result<Pipeline, Error> {
        let key = (format.as_raw(), samples.as_raw(), mask);
        if let Some(found) = self
            .context()
            .color_pipelines
            .lock()
            .map_err(|_| Error::Invalid("color clear pipeline cache"))?
            .get(&key)
            .and_then(|cached| cached.upgrade())
        {
            return Ok(Pipeline(found));
        }
        let class = numeric_class(format);
        let blend = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::from_raw(mask));
        let colors = [ColorState { format, blend }];
        let recipe = GraphicsRecipe {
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
            depth: DepthState::default(),
            depth_bounds: None,
            colors: &colors,
            depth_format: vk::Format::UNDEFINED,
            stencil_format: vk::Format::UNDEFINED,
            logic_op: None,
            blend_constants: [0.0; 4],
            sample_mask: u32::MAX,
            alpha_to_coverage: false,
            negative_one_to_one: false,
        };
        let (vertex, fragment) = shader_words(class);
        let stages = [
            DeviceShaderStage {
                stage: vk::ShaderStageFlags::VERTEX,
                spirv: &vertex,
                specialization: &[],
                subgroup32: false,
                full_subgroups: false,
            },
            DeviceShaderStage {
                stage: vk::ShaderStageFlags::FRAGMENT,
                spirv: &fragment,
                specialization: &[],
                subgroup32: false,
                full_subgroups: false,
            },
        ];
        let pipeline = self.graphics(
            &recipe,
            &stages,
            &[],
            samples,
            false,
            0,
            vk::FragmentShadingRateCombinerOpKHR::KEEP,
        )?;
        self.context()
            .color_pipelines
            .lock()
            .map_err(|_| Error::Invalid("color clear pipeline cache"))?
            .insert(key, Arc::downgrade(&pipeline.0));
        Ok(pipeline)
    }
}

fn numeric_class(format: vk::Format) -> u8 {
    use vk::Format as F;
    match format {
        F::R8_UINT
        | F::R8G8_UINT
        | F::R8G8B8_UINT
        | F::R8G8B8A8_UINT
        | F::B8G8R8_UINT
        | F::B8G8R8A8_UINT
        | F::R16_UINT
        | F::R16G16_UINT
        | F::R16G16B16_UINT
        | F::R16G16B16A16_UINT
        | F::R32_UINT
        | F::R32G32_UINT
        | F::R32G32B32_UINT
        | F::R32G32B32A32_UINT
        | F::A2B10G10R10_UINT_PACK32
        | F::A2R10G10B10_UINT_PACK32
        | F::A8B8G8R8_UINT_PACK32 => 1,
        F::R8_SINT
        | F::R8G8_SINT
        | F::R8G8B8_SINT
        | F::R8G8B8A8_SINT
        | F::B8G8R8_SINT
        | F::B8G8R8A8_SINT
        | F::R16_SINT
        | F::R16G16_SINT
        | F::R16G16B16_SINT
        | F::R16G16B16A16_SINT
        | F::R32_SINT
        | F::R32G32_SINT
        | F::R32G32B32_SINT
        | F::R32G32B32A32_SINT
        | F::A2B10G10R10_SINT_PACK32
        | F::A2R10G10B10_SINT_PACK32
        | F::A8B8G8R8_SINT_PACK32 => 2,
        _ => 0,
    }
}

fn spirv(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect()
}

fn shader_words(class: u8) -> (Vec<u32>, Vec<u32>) {
    let fragment: &[u8] = match class {
        1 => include_bytes!(concat!(env!("OUT_DIR"), "/color-clear-1.frag.spv")),
        2 => include_bytes!(concat!(env!("OUT_DIR"), "/color-clear-2.frag.spv")),
        _ => include_bytes!(concat!(env!("OUT_DIR"), "/color-clear-0.frag.spv")),
    };
    (
        spirv(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/color-clear.vert.spv"
        ))),
        spirv(fragment),
    )
}
