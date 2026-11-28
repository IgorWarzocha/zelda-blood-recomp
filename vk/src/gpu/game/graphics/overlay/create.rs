use super::*;
impl Overlay {
    pub(super) fn create(
        renderer: &GameRenderer,
        width: u32,
        height: u32,
        format: vk::Format,
    ) -> Result<Self, Error> {
        let words = |bytes: &[u8]| {
            bytes
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        let vertex = words(include_bytes!("../overlay.vert.spv"));
        let fragment = words(include_bytes!("../overlay.frag.spv"));
        let pipeline = build_overlay_pipeline(&renderer.logical.device, format, &vertex, &fragment)?;
        let mut out = Self {
            width,
            height,
            format,
            pipeline: Some(pipeline),
            image: vk::Image::null(),
            memory: None,
            view: vk::ImageView::null(),
            sampler: vk::Sampler::null(),
            staging: None,
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            initialized: false,
            pixels: None,
            upload_pending: false,
        };
        let device = &renderer.logical.device;
        let result = (|| {
            // UI pixels are encoded RGBA. Match the target transfer so opaque
            // overlay values survive either presentation storage contract.
            let pixels_format = if super::super::super::present::srgb_encoded_format(format) {
                vk::Format::R8G8B8A8_SRGB
            } else {
                vk::Format::R8G8B8A8_UNORM
            };
            let image = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(pixels_format)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
                .tiling(vk::ImageTiling::OPTIMAL);
            out.image = unsafe { device.create_image(&image, None) }.map_err(|_| Error::Memory)?;
            let allocation = renderer
                .logical
                .allocator
                .bind_local_image(out.image)
                .map_err(memory::allocation_error)?;
            out.memory = Some(allocation);
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            out.view = unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(out.image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(pixels_format)
                        .subresource_range(range),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            out.sampler = unsafe {
                device.create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .min_filter(vk::Filter::NEAREST)
                        .mag_filter(vk::Filter::NEAREST)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            out.staging = Some(Buffer::upload_staging(
                &renderer.logical.allocator,
                device,
                u64::from(width) * u64::from(height) * 4,
            )?);
            let sizes = [vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)];
            out.pool = unsafe {
                device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&sizes),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            let layout = out.pipeline.as_ref().ok_or(Error::Pipeline)?.set_layout;
            out.set = unsafe {
                device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(out.pool)
                        .set_layouts(&[layout]),
                )
            }
            .map_err(|_| Error::Memory)?[0];
            let info = [vk::DescriptorImageInfo::default()
                .sampler(out.sampler)
                .image_view(out.view)
                .image_layout(vk::ImageLayout::GENERAL)];
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(out.set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                        .image_info(&info)],
                    &[],
                )
            };
            Ok(())
        })();
        if let Err(error) = result {
            out.destroy(device);
            return Err(error);
        }
        Ok(out)
    }
}

fn build_overlay_pipeline(
    device: &ash::Device,
    format: vk::Format,
    vertex: &[u32],
    fragment: &[u32],
) -> Result<OverlayPipeline, Error> {
    let binding = [vk::DescriptorSetLayoutBinding::default()
        .binding(0)
        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
    let set_layout = unsafe {
        device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding),
            None,
        )
    }
    .map_err(|_| Error::Pipeline)?;
    let layout = match unsafe {
        device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]),
            None,
        )
    } {
        Ok(layout) => layout,
        Err(_) => {
            unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
            return Err(Error::Pipeline);
        }
    };
    let colors = [super::super::ColorState {
        format,
        blend: vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(true)
            .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA),
    }];
    let recipe = super::super::GraphicsRecipe {
        vertex_bindings: &[],
        vertex_attributes: &[],
        topology: vk::PrimitiveTopology::TRIANGLE_STRIP,
        primitive_restart: false,
        raster: super::super::RasterState::default(),
        depth: super::super::DepthState::default(),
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
    let stages = [
        super::super::DeviceShaderStage {
            stage: vk::ShaderStageFlags::VERTEX,
            spirv: vertex,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        },
        super::super::DeviceShaderStage {
            stage: vk::ShaderStageFlags::FRAGMENT,
            spirv: fragment,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        },
    ];
    let options = super::super::DeviceGraphicsOptions {
        layout,
        ..Default::default()
    };
    let handle =
        match unsafe { super::super::create_device_graphics(device, &recipe, &stages, &options, None) }
        {
            Ok(handle) => handle,
            Err(_) => {
                unsafe {
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(Error::Pipeline);
            }
        };
    Ok(OverlayPipeline {
        handle,
        layout,
        set_layout,
    })
}
