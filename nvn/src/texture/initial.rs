//! Immutable, one-shot initialization known before a texture is published.
//! Keep command storage and its inputs until physical graphics retirement.
use super::{TextureInfo, TextureUpload, aspects, payload_size};
use crate::{
    Error, Preparation, Surface,
    allocation::{Buffer, Span},
    context::Context,
    program::storage::Slot,
    surface::Image,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(crate) struct Initial {
    ctx: Arc<Context>,
    slot: Option<Slot>,
    _payload: Payload,
}

enum Payload {
    Astc(crate::astc::Payload),
    Linear {
        source: Span,
        regions: Vec<vk::BufferImageCopy>,
    },
}

impl Initial {
    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.slot.as_ref().unwrap().command()
    }
}

impl Drop for Initial {
    fn drop(&mut self) {
        // Reset the unsubmitted or physically retired slot before dropping
        // staging, decoder state and the original buffer leases it references.
        self.ctx.retire_program_storage(self.slot.take().unwrap());
    }
}

impl Preparation {
    pub fn prepare_initial_texture(
        &self,
        info: TextureInfo,
        uploads: &[TextureUpload<'_>],
    ) -> Result<Surface, Error> {
        let ctx = self.context();
        let surface = Image::allocate(ctx, info)?;
        let initial = if surface.0.astc.is_some() {
            let regions = uploads
                .iter()
                .map(|u| crate::TextureRegionUpload {
                    region: crate::TextureRegion {
                        level: u.level,
                        layer: u.layer,
                        aspects: u.aspects,
                        offset: [0; 3],
                        extent: u.extent,
                    },
                    bytes: u.bytes,
                })
                .collect::<Vec<_>>();
            Payload::Astc(self.0.astc.initial(&surface, &self.0.uploads, &regions)?)
        } else {
            Payload::linear(&surface.0, uploads)?
        };
        let recorded = Initial {
            ctx: ctx.clone(),
            slot: Some(ctx.program_storage()?),
            _payload: initial,
        };
        recorded.slot.as_ref().unwrap().record(|cmd| {
            unsafe {
                ctx.vk.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
            }
            recorded._payload.record(&surface, cmd);
            unsafe { ctx.vk.end_command_buffer(cmd)? };
            Ok(())
        })?;
        platform::frame_trace::event(
            "nvn_texture_initial_prepared",
            format_args!(
                "image={:x} format={} astc={} bytes={}",
                surface.identity(),
                info.format.as_raw(),
                surface.0.astc.is_some(),
                surface.allocation_bytes()
            ),
        );
        surface.arm_initial(recorded);
        Ok(surface)
    }
}

impl Payload {
    fn linear(image: &Image, uploads: &[TextureUpload<'_>]) -> Result<Self, Error> {
        if uploads.is_empty()
            || image.info.samples != 1
            || !image.info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Invalid("texture upload usage"));
        }
        let mut regions = Vec::with_capacity(uploads.len());
        let mut chunks = Vec::with_capacity(uploads.len());
        let mut seen = std::collections::HashSet::new();
        let mut bytes = 0u64;
        for u in uploads {
            if u.level >= image.info.levels
                || u.layer >= image.info.layers
                || u.aspects.as_raw().count_ones() != 1
                || !aspects(image.format).contains(u.aspects)
                || !seen.insert((u.level, u.layer, u.aspects))
            {
                return Err(Error::Invalid("texture upload subresource"));
            }
            let extent = image.info.extent.map(|n| (n >> u.level).max(1));
            if u.extent != extent {
                return Err(Error::Invalid("upload requires one complete subresource"));
            }
            let needed = payload_size(image.format, u.aspects, extent)?;
            if needed != u.bytes.len() as u64 {
                return Err(Error::Invalid("texture payload length"));
            }
            let offset = bytes
                .checked_add(15)
                .ok_or(Error::Invalid("upload overflow"))?
                & !15;
            bytes = offset
                .checked_add(needed)
                .ok_or(Error::Invalid("upload overflow"))?;
            regions.push(
                vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_extent(vk::Extent3D {
                        width: extent[0],
                        height: extent[1],
                        depth: extent[2],
                    })
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(u.aspects)
                            .mip_level(u.level)
                            .base_array_layer(u.layer)
                            .layer_count(1),
                    ),
            );
            chunks.push((offset, u.bytes));
        }
        let buffer = Buffer::upload_chunks(&image.ctx, bytes, &chunks)?;
        Ok(Self::Linear {
            source: Span {
                buffer,
                offset: 0,
                len: bytes,
            },
            regions,
        })
    }

    fn record(&self, surface: &Surface, cmd: vk::CommandBuffer) {
        let image = &surface.0;
        image.barrier(cmd, true, P::COPY, A::TRANSFER_WRITE);
        match self {
            Self::Astc(decode) => {
                decode.record(surface, cmd);
                decode.release_seed_blocks(surface, cmd);
            }
            Self::Linear { source, regions } => unsafe {
                image.ctx.vk.cmd_copy_buffer_to_image(
                    cmd,
                    source.buffer.handle,
                    image.handle,
                    vk::ImageLayout::GENERAL,
                    regions,
                );
            },
        }
        let visible = [image
            .shader_read_release()
            .src_stage_mask(P::COPY)
            .src_access_mask(A::TRANSFER_WRITE)
            .dst_stage_mask(P::ALL_COMMANDS)
            .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)];
        unsafe {
            image.ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&visible),
            );
        }
    }
}
