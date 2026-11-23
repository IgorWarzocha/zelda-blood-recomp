//! Immutable, one-shot initialization known before a texture is published.
//! Keep command storage and its inputs until physical graphics retirement.
use super::{TextureInfo, packed::Packed};
use crate::{
    Error, Preparation, Surface,
    allocation::Span,
    context::Context,
    guest_layout::{Layout, TexDesc},
    program::storage::Slot,
    surface::Image,
    tiling::{PackedSeed, capture},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(crate) struct Initial {
    ctx: Arc<Context>,
    slot: Option<Slot>,
    _payload: Payload,
}

enum Payload {
    Astc(crate::astc::InitialSeed),
    Linear {
        source: Span,
        regions: Vec<vk::BufferImageCopy>,
        _capture: Option<Arc<capture::Packed>>,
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
    pub fn prepare_initial_packed_texture(
        &self,
        info: TextureInfo,
        desc: &TexDesc,
        layout: &Layout,
        source: &[u8],
    ) -> Result<Surface, Error> {
        self.prepare_initial(info, desc, layout, source, None)
    }

    pub fn prepare_initial_captured_texture(&self, capture: &PackedSeed) -> Result<Surface, Error> {
        if !Arc::ptr_eq(self.context(), &capture.source.span().buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        self.prepare_initial(
            capture.info,
            &capture.desc,
            &capture.layout,
            capture.bytes(),
            Some(&capture.source),
        )
    }

    fn prepare_initial(
        &self,
        info: TextureInfo,
        desc: &TexDesc,
        layout: &Layout,
        source: &[u8],
        capture: Option<&Arc<capture::Packed>>,
    ) -> Result<Surface, Error> {
        let ctx = self.context();
        let packed = Packed::new(info, desc, layout, source)?;
        let surface = ctx.allocate_required("texture-initial-image", || {
            Image::allocate_initial(ctx, info)
        })?;
        let (initial, route) = if surface.0.astc.is_some() {
            let astc = self.0.astc.initial_packed(&surface, &packed)?;
            let route = astc.route();
            (Payload::Astc(astc), route)
        } else if let Some(capture) = capture
            && let Some(regions) = packed.linear_copies(&surface, capture.span())?
        {
            (
                Payload::Linear {
                    source: capture.span().clone(),
                    regions,
                    _capture: Some(capture.clone()),
                },
                "captured-linear",
            )
        } else {
            (Payload::linear(&surface, &packed)?, "image-transfer")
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
        packed.trace(&surface, info.format, route);
        surface.arm_initial(recorded);
        Ok(surface)
    }
}

impl Payload {
    fn linear(image: &Surface, packed: &Packed<'_>) -> Result<Self, Error> {
        let regions = packed
            .parts()
            .iter()
            .map(|part| Ok(part.region.prepare(image)?.copy.buffer_offset(part.offset)))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Self::Linear {
            source: packed.staged(&image.0.ctx)?,
            regions,
            _capture: None,
        })
    }

    fn record(&self, surface: &Surface, cmd: vk::CommandBuffer) {
        let image = &surface.0;
        let (stage, access) = match self {
            Self::Astc(decode) => decode.write_scope(),
            Self::Linear { .. } => (P::COPY, A::TRANSFER_WRITE),
        };
        image.barrier(cmd, true, stage, access);
        match self {
            Self::Astc(decode) => decode.record(surface, cmd),
            Self::Linear {
                source, regions, ..
            } => unsafe {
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
            .src_stage_mask(stage)
            .src_access_mask(access)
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
