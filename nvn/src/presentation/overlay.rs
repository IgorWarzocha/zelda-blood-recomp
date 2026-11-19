use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use std::sync::Arc;

/// Tightly packed straight-alpha host UI, never guest image data.
pub struct PresentOverlay<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a Arc<Vec<u8>>,
}

struct Pixels {
    rgba: Arc<Vec<u8>>,
    buffer: Arc<Buffer>,
    shape: [u32; 2],
}

pub(super) struct Paint {
    set: vk::DescriptorSet,
    shape: [u32; 3],
}

pub(super) struct Overlay {
    ctx: Arc<Context>,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    slots: Vec<(vk::DescriptorSet, Option<Arc<Buffer>>)>,
    latest: Option<Pixels>,
    max_bytes: u64,
    srgb: bool,
}

impl Overlay {
    pub fn new(
        ctx: &Arc<Context>,
        target: vk::Format,
        srgb: bool,
        slots: u32,
    ) -> Result<Self, Error> {
        let max_bytes = u64::from(ctx.caps.limits.max_storage_buffer_range);
        let mut renderer = Self {
            ctx: ctx.clone(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            pool: vk::DescriptorPool::null(),
            slots: Vec::new(),
            latest: None,
            max_bytes,
            srgb,
        };
        let d = &ctx.vk;
        let ty = vk::DescriptorType::STORAGE_BUFFER;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(ty)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .size(12)];
        unsafe {
            renderer.set_layout = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            renderer.layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[renderer.set_layout])
                    .push_constant_ranges(&ranges),
                None,
            )?;
            renderer.pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(slots)
                    .pool_sizes(&[vk::DescriptorPoolSize::default()
                        .ty(ty)
                        .descriptor_count(slots)]),
                None,
            )?;
            renderer.slots = d
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(renderer.pool)
                        .set_layouts(&vec![renderer.set_layout; slots as usize]),
                )?
                .into_iter()
                .map(|set| (set, None))
                .collect();
        }
        renderer.pipeline = build_pipeline(d, renderer.layout, target)?;
        Ok(renderer)
    }

    /// Only the retired WSI slot's descriptor may change. Unchanged immutable
    /// pixels share one upload across all in-flight slots.
    pub fn prepare(&mut self, frame: PresentOverlay<'_>, slot: usize) -> Result<Paint, Error> {
        let shape = [frame.width, frame.height];
        if self
            .latest
            .as_ref()
            .is_none_or(|prev| !Arc::ptr_eq(&prev.rgba, frame.rgba) || prev.shape != shape)
        {
            let bytes = u64::from(frame.width)
                .checked_mul(u64::from(frame.height))
                .and_then(|n| n.checked_mul(4));
            if !bytes.is_some_and(|n| n != 0 && n <= self.max_bytes && n == frame.rgba.len() as u64)
            {
                return Err(Error::Invalid("invalid native overlay dimensions"));
            }
            self.latest = Some(Pixels {
                rgba: frame.rgba.clone(),
                buffer: Buffer::upload(&self.ctx, frame.rgba)?,
                shape,
            });
        }
        let buffer = &self.latest.as_ref().unwrap().buffer;
        let (set, pinned) = &mut self.slots[slot];
        if pinned
            .as_ref()
            .is_none_or(|prev| !Arc::ptr_eq(prev, buffer))
        {
            let info = [vk::DescriptorBufferInfo::default()
                .buffer(buffer.handle)
                .range(buffer.size)];
            let write = [vk::WriteDescriptorSet::default()
                .dst_set(*set)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&info)];
            unsafe { self.ctx.vk.update_descriptor_sets(&write, &[]) };
            *pinned = Some(buffer.clone());
        }
        Ok(Paint {
            set: *set,
            shape: [frame.width, frame.height, u32::from(self.srgb)],
        })
    }

    pub fn record(
        &self,
        cmd: vk::CommandBuffer,
        paint: Paint,
        view: vk::ImageView,
        extent: vk::Extent2D,
    ) {
        let render_area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        };
        let color = [vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(render_area)
            .color_attachments(&color);
        let viewport = [vk::Viewport::default()
            .width(extent.width as f32)
            .height(extent.height as f32)
            .max_depth(1.0)];
        let mut constants = [0u8; 12];
        for (chunk, value) in constants.chunks_exact_mut(4).zip(paint.shape) {
            chunk.copy_from_slice(&value.to_le_bytes());
        }
        let d = &self.ctx.vk;
        unsafe {
            d.cmd_begin_rendering(cmd, &info);
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[paint.set],
                &[],
            );
            d.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                &constants,
            );
            d.cmd_set_viewport(cmd, 0, &viewport);
            d.cmd_set_scissor(cmd, 0, &[render_area]);
            d.cmd_draw(cmd, 3, 1, 0, 0);
            d.cmd_end_rendering(cmd);
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // Swapchain retires all slot command buffers before dropping this owner.
        let d = &self.ctx.vk;
        unsafe {
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

fn build_pipeline(
    d: &ash::Device,
    layout: vk::PipelineLayout,
    target: vk::Format,
) -> Result<vk::Pipeline, Error> {
    let module = |bytes: &[u8]| {
        let words = ash::util::read_spv(&mut std::io::Cursor::new(bytes))
            .map_err(|_| Error::Invalid("invalid native overlay SPIR-V"))?;
        Ok::<_, Error>(unsafe {
            d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }?)
    };
    let vertex = module(include_bytes!("overlay.vert.spv"))?;
    let result = (|| {
        let fragment = module(include_bytes!("overlay.frag.spv"))?;
        let result = create_pipeline(d, layout, target, vertex, fragment);
        unsafe { d.destroy_shader_module(fragment, None) };
        result
    })();
    unsafe { d.destroy_shader_module(vertex, None) };
    result
}

fn create_pipeline(
    d: &ash::Device,
    layout: vk::PipelineLayout,
    target: vk::Format,
    vertex: vk::ShaderModule,
    fragment: vk::ShaderModule,
) -> Result<vk::Pipeline, Error> {
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vertex)
            .name(c"main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(fragment)
            .name(c"main"),
    ];
    let vertex = vk::PipelineVertexInputStateCreateInfo::default();
    let input = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.0);
    let msaa = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let attachments = [vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(true)
        .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
    let dynamic = vk::PipelineDynamicStateCreateInfo::default()
        .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
    let formats = [target];
    let mut rendering =
        vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
    let create = vk::GraphicsPipelineCreateInfo::default()
        .layout(layout)
        .stages(&stages)
        .vertex_input_state(&vertex)
        .input_assembly_state(&input)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&msaa)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .push_next(&mut rendering);
    match unsafe { d.create_graphics_pipelines(vk::PipelineCache::null(), &[create], None) } {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((part, result)) => {
            for pipeline in part {
                unsafe { d.destroy_pipeline(pipeline, None) };
            }
            Err(result.into())
        }
    }
}
