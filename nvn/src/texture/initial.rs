//! Immutable, one-shot initialization known before a texture is published.
use super::{TextureInfo, packed::Packed};
use crate::{
    Error, Preparation, Surface,
    allocation::Span,
    guest_layout::{Layout, TexDesc},
    surface::Image,
    tiling::{PackedSeed, capture, seed::Geometry},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(crate) struct Initial {
    payload: Payload,
}

enum Payload {
    Zero,
    Astc(crate::astc::InitialSeed),
    Linear {
        source: Span,
        regions: Vec<vk::BufferImageCopy>,
        _capture: Option<Arc<capture::Packed>>,
    },
}

impl Initial {
    pub(crate) fn record(&self, surface: &Surface, cmd: vk::CommandBuffer) {
        self.payload.record(surface, cmd);
    }
}

impl Preparation {
    /// An exact all-zero packed snapshot. Swizzling and row padding cannot
    /// change a zero bit, but conversions and encoded formats can.
    pub fn prepare_initial_zero_texture(
        &self,
        info: TextureInfo,
        desc: &TexDesc,
        layout: &Layout,
    ) -> Result<Option<Surface>, Error> {
        let decline = |reason: &'static str| {
            platform::frame_trace::event(
                "nvn_texture_lane_decline",
                format_args!(
                    "route=zero-clear reason={reason} format={}",
                    info.format.as_raw()
                ),
            );
            Ok(None)
        };
        // Ordinary scalar/packed color through B10G11R11 and plain depth.
        // Shared exponents, compressed data and stencil stay on the byte path.
        if !(1..=vk::Format::B10G11R11_UFLOAT_PACK32.as_raw()).contains(&info.format.as_raw())
            && !matches!(info.format, vk::Format::D16_UNORM | vk::Format::D32_SFLOAT)
        {
            return decline("clear-format");
        }
        let geometry = match Geometry::admit(info, desc, layout, layout.size as usize, false)? {
            Ok(geometry) => geometry,
            Err(reason) => return decline(reason),
        };
        let plan = match geometry.plan()? {
            Ok(plan) => plan,
            Err(reason) => return decline(reason),
        };
        let ctx = self.context();
        let surface = ctx.allocate_required("texture-initial-image", || {
            Image::allocate_initial(ctx, info)
        })?;
        surface.arm_initial(Initial {
            payload: Payload::Zero,
        });
        platform::frame_trace::event(
            "nvn_texture_initial_prepared",
            format_args!(
                "image={:x} format={} astc=false bytes={} route=zero-clear packed_bytes={} dense_bytes={} parts={} conversion=false",
                surface.identity(),
                info.format.as_raw(),
                surface.allocation_bytes(),
                layout.size,
                plan.dense_bytes,
                u64::from(info.layers) * u64::from(info.levels),
            ),
        );
        Ok(Some(surface))
    }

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
        let recorded = Initial { payload: initial };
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
            Self::Zero => (P::CLEAR, A::TRANSFER_WRITE),
            Self::Astc(decode) => decode.write_scope(),
            Self::Linear { .. } => (P::COPY, A::TRANSFER_WRITE),
        };
        image.barrier(cmd, true, stage, access);
        match self {
            Self::Zero => image.clear_range(cmd, image.full_range(), &vk::ClearValue::default()),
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
