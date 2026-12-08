//! Compressed-to-compressed transfers never pass through decoded RGBA.
use super::{Blocks, Decode, Format, Surface, TextureRegion, astc_target, encoded, plan::Plan};
use crate::{Error, PhysicalSlice, allocation::Span, context::Context};
use std::sync::Arc;

pub(crate) struct Read {
    pub image: Surface,
    pub region: TextureRegion,
    pub target: Span,
    copy: encoded::Copy,
}
impl Read {
    pub fn record(&self, cmd: ash::vk::CommandBuffer) {
        self.copy.record(cmd);
    }

    pub(crate) fn prepare(
        ctx: &Arc<Context>,
        image: &Surface,
        region: TextureRegion,
        dst: &PhysicalSlice,
        row: u64,
        slice: u64,
    ) -> Result<(Self, Span), Error> {
        let fmt = astc_target(ctx, image)?;
        let plan = Plan::new(image, fmt, region, row, slice)?;
        let dst = dst.slice(0, plan.bytes)?;
        if dst.span.offset % 4 != 0
            || !image
                .0
                .info
                .usage
                .contains(ash::vk::ImageUsageFlags::TRANSFER_SRC)
        {
            return Err(Error::Invalid("ASTC compressed copy alignment or usage"));
        }
        let blocks = Blocks::get(image, fmt, region)?;
        let copy = blocks.download(dst.span.clone(), &plan);
        let span = dst.span;
        Ok((
            Self {
                image: image.clone(),
                region,
                target: span.clone(),
                copy,
            },
            span,
        ))
    }

    pub(crate) fn move_astc(
        ctx: &Arc<Context>,
        astc: &super::Decoder,
        src: &Surface,
        from: TextureRegion,
        src_format: Format,
        dst: &Surface,
        to: TextureRegion,
        dst_format: Format,
    ) -> Result<Decode, Error> {
        if src.0.info.format != dst.0.info.format || from.extent != to.extent {
            return Err(Error::Invalid(
                "ASTC block copy needs matching format and extent",
            ));
        }
        let _ = astc_target(ctx, src)?;
        let _ = astc_target(ctx, dst)?;
        let origin = Blocks::get(src, src_format, from)?;
        let plan = Plan::new(dst, dst_format, to, origin.pitch, origin.slice)?;
        let upload = plan.capture(dst, dst_format, origin.span)?;
        Ok(Decode {
            image: dst.clone(),
            payload: super::Payload {
                workspace: astc.workspace(dst)?,
                format: dst_format,
                uploads: vec![upload],
                layers: Vec::new(),
            },
        })
    }
}
