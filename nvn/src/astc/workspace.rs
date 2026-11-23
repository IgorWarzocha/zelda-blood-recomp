//! One descriptorless decoder and bounded pixel strip per native device.
use super::{Format, plan::PIXEL_BYTES};
use crate::{Error, allocation::Buffer, context::Context, kernel::Kernel};
use ash::vk;
use native_vk::graphics::{ASTC_BLOCK_PLANE_SPIRV, ASTC_TABLES};
use std::sync::Arc;

pub(super) struct Workspace {
    pipeline: Kernel,
    pub pixels: Arc<Buffer>,
    tables: Arc<Buffer>,
}

impl Workspace {
    pub fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        Ok(Self {
            pipeline: Kernel::new(ctx, ASTC_BLOCK_PLANE_SPIRV, 64, "nvn.astc_blocks")?,
            pixels: Buffer::new(ctx, PIXEL_BYTES, false)?,
            tables: Buffer::upload(ctx, &ASTC_TABLES)?,
        })
    }
    pub fn dispatch(
        &self,
        cmd: vk::CommandBuffer,
        [width, height]: [u32; 2],
        src: u64,
        pitch: u32,
        f: Format,
        [layers, stride]: [u32; 2],
    ) {
        let [bw, bh] = f.block;
        let bx = width.div_ceil(bw);
        let by = height.div_ceil(bh);
        let words = [
            0,
            0,
            width,
            height,
            bw,
            bh,
            bx,
            stride,
            u32::from(f.srgb),
            pitch,
        ];
        let addresses = [src, self.pixels.address, self.tables.address];
        let push: [u8; 64] = std::array::from_fn(|i| {
            if i < 40 {
                words[i / 4].to_le_bytes()[i % 4]
            } else {
                addresses[(i - 40) / 8].to_le_bytes()[i % 8]
            }
        });
        let d = &self.pipeline.ctx.vk;
        unsafe {
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline.handle);
            d.cmd_push_constants(
                cmd,
                self.pipeline.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push,
            );
            d.cmd_dispatch(cmd, bx.div_ceil((64 / (bw * bh)).max(1)), by, layers);
        }
    }
}
