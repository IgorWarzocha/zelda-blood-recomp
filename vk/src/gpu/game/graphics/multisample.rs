//! Queue-ordered per-sample transfers. Never resolve guest samples together.
mod pipeline;
mod scratch;
use super::super::GameRenderer;
use crate::Error;
use ash::vk;
pub(super) use pipeline::Pipelines;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SampleComponent {
    Float,
    Sint,
    Uint,
}

/// Sample-major native-format planes. Padding between planes is not texel data.
#[derive(Clone, Copy, Debug)]
pub struct SamplePlaneLayout {
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    pub texel_bytes: u32,
    pub plane_bytes: u64,
    pub plane_stride: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
struct Key {
    upload: bool,
    format: vk::Format,
    samples: vk::SampleCountFlags,
    mode: u32,
}

fn plane_format(format: vk::Format, aspect: vk::ImageAspectFlags) -> Result<vk::Format, Error> {
    if aspect == vk::ImageAspectFlags::COLOR {
        let (_, _, bytes) = super::upload::block(format)?;
        return Ok(match bytes {
            1 => vk::Format::R8_UINT,
            2 => vk::Format::R16_UINT,
            4 => vk::Format::R32_UINT,
            8 => vk::Format::R32G32_UINT,
            16 => vk::Format::R32G32B32A32_UINT,
            _ => return Err(Error::Unsupported),
        });
    }
    if aspect == vk::ImageAspectFlags::STENCIL {
        return Ok(vk::Format::S8_UINT);
    }
    if aspect != vk::ImageAspectFlags::DEPTH {
        return Err(Error::Unsupported);
    }
    Ok(match format {
        vk::Format::D16_UNORM | vk::Format::D16_UNORM_S8_UINT => vk::Format::D16_UNORM,
        vk::Format::D24_UNORM_S8_UINT | vk::Format::X8_D24_UNORM_PACK32 => {
            vk::Format::X8_D24_UNORM_PACK32
        }
        vk::Format::D32_SFLOAT | vk::Format::D32_SFLOAT_S8_UINT => vk::Format::D32_SFLOAT,
        _ => return Err(Error::Unsupported),
    })
}

impl GameRenderer {
    pub fn texture_sample_planes(
        &self,
        image: u64,
        aspect: vk::ImageAspectFlags,
    ) -> Result<SamplePlaneLayout, Error> {
        let image = self.graphics.images.get(&image).ok_or(Error::Missing)?;
        if !image.aspect.contains(aspect)
            || aspect.as_raw().count_ones() != 1
            || image.kind != vk::ImageType::TYPE_2D
            || image.levels != 1
            || image.samples == vk::SampleCountFlags::TYPE_1
        {
            return Err(Error::Unsupported);
        }
        let (_, _, bytes) = super::upload::aspect_block(image.format, aspect)?;
        let plane_bytes = u64::from(image.extent.width)
            .checked_mul(u64::from(image.extent.height))
            .and_then(|n| n.checked_mul(u64::from(bytes)))
            .ok_or(Error::Memory)?;
        let plane_stride = plane_bytes.checked_add(3).ok_or(Error::Memory)? & !3;
        let samples = image.samples.as_raw();
        let total_bytes = plane_stride
            .checked_mul(u64::from(samples - 1))
            .and_then(|n| n.checked_add(plane_bytes))
            .ok_or(Error::Memory)?;
        Ok(SamplePlaneLayout {
            width: image.extent.width,
            height: image.extent.height,
            samples,
            texel_bytes: bytes,
            plane_bytes,
            plane_stride,
            total_bytes,
        })
    }

    pub fn upload_texture_samples(
        &mut self,
        image: u64,
        buffer: u64,
        offset: u64,
        layer: u32,
        aspect: vk::ImageAspectFlags,
        component: SampleComponent,
    ) -> Result<(), Error> {
        self.transfer_texture_samples(image, buffer, offset, layer, aspect, component, true)
    }

    pub fn download_texture_samples(
        &mut self,
        image: u64,
        buffer: u64,
        offset: u64,
        layer: u32,
        aspect: vk::ImageAspectFlags,
        component: SampleComponent,
    ) -> Result<(), Error> {
        self.transfer_texture_samples(image, buffer, offset, layer, aspect, component, false)
    }

    fn transfer_texture_samples(
        &mut self,
        image_id: u64,
        buffer_id: u64,
        offset: u64,
        layer: u32,
        aspect: vk::ImageAspectFlags,
        _component: SampleComponent,
        upload: bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let layout = self.texture_sample_planes(image_id, aspect)?;
        let image = &self.graphics.images[&image_id];
        let buffer = self.buffers.get(&buffer_id).ok_or(Error::Missing)?;
        if layer >= image.layers
            || offset % u64::from(layout.texel_bytes.max(4)) != 0
            || offset
                .checked_add(layout.total_bytes)
                .is_none_or(|n| n > buffer.size)
        {
            return Err(Error::Memory);
        }
        let mode = if aspect == vk::ImageAspectFlags::DEPTH {
            3
        } else if aspect == vk::ImageAspectFlags::STENCIL {
            4
        } else {
            2
        };
        if upload && self.logical.core_features.sample_rate_shading == 0 {
            return Err(Error::Unsupported);
        }
        if mode == 4 && !self.logical.shader_stencil_export {
            return Err(Error::Unsupported);
        }
        if !upload && !image.initialized[(layer * image.levels) as usize].contains(aspect) {
            return Err(Error::Missing);
        }
        let plane_format = plane_format(image.format, aspect)?;
        if aspect == vk::ImageAspectFlags::COLOR && !image.view_formats().contains(&plane_format) {
            return Err(Error::Unsupported);
        }
        // UINT format-class views carry raw color bits, including NaN payloads,
        // sRGB encodings and packed floats. No float convert/store roundtrip.
        let format = if upload && mode >= 3 {
            image.format
        } else {
            plane_format
        };
        let key = Key {
            upload,
            format,
            samples: if upload {
                image.samples
            } else {
                vk::SampleCountFlags::TYPE_1
            },
            mode,
        };
        let image_handle = image.handle;
        let buffer_handle = buffer.buffer;
        let device = self.logical.device.clone();
        self.graphics
            .multisample
            .prepare(&device, &self.logical.pipeline_cache, key)?;
        let pipeline = &self.graphics.multisample.entries[&key];
        let (pipeline_handle, pipeline_layout, set_layout) =
            (pipeline.pipeline, pipeline.layout, pipeline.descriptors);
        let scratch = scratch::Allocation::create(
            &device,
            &self.logical.allocator,
            plane_format,
            layout.width,
            layout.height,
            layout.samples,
            image_handle,
            if mode >= 3 {
                image.format
            } else {
                plane_format
            },
            layer,
            aspect,
            upload,
            set_layout,
        )?;
        let result = (|| {
            self.finish_counter_segment("sample-transfer")?;
            let command = self.begin_graphics()?;
            self.note_image_uses(command, [image_handle]);
            super::command::memory_barrier(&device, command);
            super::command::image_barrier(
                &device,
                command,
                scratch.image,
                scratch.aspect,
                1,
                layout.samples,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::GENERAL,
            );
            self.note_buffer_ranges((0..layout.samples).map(|s| {
                (
                    buffer_id,
                    offset + u64::from(s) * layout.plane_stride,
                    layout.plane_bytes,
                )
            }))?;
            let regions: Vec<_> = (0..layout.samples)
                .map(|sample| {
                    vk::BufferImageCopy::default()
                        .buffer_offset(offset + u64::from(sample) * layout.plane_stride)
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(scratch.aspect)
                                .mip_level(0)
                                .base_array_layer(sample)
                                .layer_count(1),
                        )
                        .image_extent(vk::Extent3D {
                            width: layout.width,
                            height: layout.height,
                            depth: 1,
                        })
                })
                .collect();
            if upload {
                unsafe {
                    device.cmd_copy_buffer_to_image(
                        command,
                        buffer_handle,
                        scratch.image,
                        vk::ImageLayout::GENERAL,
                        &regions,
                    );
                }
                super::command::memory_barrier(&device, command);
            }
            for sample in 0..if upload { 1 } else { layout.samples } {
                let attachment = vk::RenderingAttachmentInfo::default()
                    .image_view(if upload {
                        scratch.target
                    } else {
                        scratch.layers[sample as usize]
                    })
                    .image_layout(vk::ImageLayout::GENERAL)
                    .load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .store_op(vk::AttachmentStoreOp::STORE);
                let colors = if mode < 3 {
                    vec![attachment]
                } else {
                    Vec::new()
                };
                let mut rendering = vk::RenderingInfo::default()
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: vk::Extent2D {
                            width: layout.width,
                            height: layout.height,
                        },
                    })
                    .layer_count(1)
                    .color_attachments(&colors);
                if mode == 3 {
                    rendering = rendering.depth_attachment(&attachment);
                }
                if mode == 4 {
                    rendering = rendering.stencil_attachment(&attachment);
                }
                unsafe {
                    device.cmd_begin_rendering(command, &rendering);
                    device.cmd_bind_pipeline(
                        command,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline_handle,
                    );
                    device.cmd_bind_descriptor_sets(
                        command,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline_layout,
                        0,
                        &[scratch.set],
                        &[],
                    );
                    device.cmd_set_viewport(
                        command,
                        0,
                        &[vk::Viewport {
                            x: 0.,
                            y: 0.,
                            width: layout.width as f32,
                            height: layout.height as f32,
                            min_depth: 0.,
                            max_depth: 1.,
                        }],
                    );
                    device.cmd_set_scissor(
                        command,
                        0,
                        &[vk::Rect2D {
                            offset: vk::Offset2D::default(),
                            extent: vk::Extent2D {
                                width: layout.width,
                                height: layout.height,
                            },
                        }],
                    );
                    if !upload {
                        device.cmd_push_constants(
                            command,
                            pipeline_layout,
                            vk::ShaderStageFlags::FRAGMENT,
                            0,
                            &sample.to_ne_bytes(),
                        );
                    }
                    device.cmd_draw(command, 3, 1, 0, 0);
                    device.cmd_end_rendering(command);
                }
            }
            super::command::memory_barrier(&device, command);
            if !upload {
                unsafe {
                    device.cmd_copy_image_to_buffer(
                        command,
                        scratch.image,
                        vk::ImageLayout::GENERAL,
                        buffer_handle,
                        &regions,
                    );
                }
            }
            super::command::memory_barrier(&device, command);
            self.finish_graphics()
        })();
        self.defer_release(move |device| scratch.destroy(device));
        result?;
        if upload {
            self.note_texture_write(image_id)?;
            self.graphics
                .images
                .get_mut(&image_id)
                .ok_or(Error::Missing)?
                .initialized[layer as usize] |= aspect;
        }
        Ok(())
    }
}
