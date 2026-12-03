//! Compressed-to-compressed transfers never pass through decoded RGBA.
use super::{Blocks, Decode, Format, Recorder, Surface, TextureRegion, encoded, plan::Plan};
use crate::{Error, PhysicalSlice, allocation::Span, commands::Op};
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
}
impl Recorder<'_> {
    pub(crate) fn export_astc(
        &mut self,
        image: &Surface,
        region: TextureRegion,
        dst: &PhysicalSlice,
        row: u64,
        slice: u64,
    ) -> Result<(), Error> {
        let fmt = self.astc_target(image)?;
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
        if plan.packed() {
            self.attach(&dst, false, true, true)?;
        } else {
            for (at, len) in plan.row_ranges() {
                self.attach(&dst.slice(at, len)?, false, true, true)?;
            }
        }
        let blocks = Blocks::get(image, fmt, region)?;
        let copy = blocks.download(dst.span.clone(), &plan);
        self.ops.push(Op::ReadBlocks(Arc::new(Read {
            image: image.clone(),
            region,
            target: dst.span,
            copy,
        })));
        Ok(())
    }

    pub(crate) fn move_astc(
        &self,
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
        let origin = Blocks::get(src, src_format, from)?;
        let plan = Plan::new(dst, dst_format, to, origin.pitch, origin.slice)?;
        let upload = plan.capture(dst, dst_format, origin.span)?;
        Ok(Decode {
            image: dst.clone(),
            payload: super::Payload {
                workspace: self.astc.workspace(dst)?,
                format: dst_format,
                uploads: vec![upload],
                layers: Vec::new(),
            },
        })
    }
}
