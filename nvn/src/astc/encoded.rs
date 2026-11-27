//! Original ASTC blocks are a GPU resource. The RGBA image is only their sampled view.
use super::{Format, plan::Plan};
use crate::{
    Error, Surface, TextureRegion,
    allocation::{Buffer, Span},
    texture::packed::Packed,
};
use ash::vk;
use std::sync::Arc;

struct Mip {
    base: u64,
    row: u64,
    slice: u64,
    layer: u64,
}
pub(crate) struct Plane {
    buffer: Arc<Buffer>,
    mips: Vec<Mip>,
}
pub(crate) struct Blocks {
    pub span: Span,
    pub pitch: u64,
    pub slice: u64,
}

impl Plane {
    pub(super) fn handle(&self) -> vk::Buffer {
        self.buffer.handle
    }

    pub(super) fn new(image: &Surface, format: Format) -> Result<Self, Error> {
        Self::allocate(image, format, |ctx, size| {
            Buffer::astc_blocks(ctx, size, false)
        })
    }

    pub(super) fn device_seed(
        image: &Surface,
        format: Format,
        archive: bool,
    ) -> Result<Self, Error> {
        Self::allocate(image, format, |ctx, size| {
            if archive {
                Buffer::astc_blocks(ctx, size, true)
            } else {
                Buffer::new(ctx, size, false)
            }
        })
    }

    fn allocate(
        image: &Surface,
        format: Format,
        buffer: impl FnOnce(&Arc<crate::context::Context>, u64) -> Result<Arc<Buffer>, Error>,
    ) -> Result<Self, Error> {
        let i = image.0.info;
        let mut size = 0u64;
        let mut mips = Vec::new();
        let overflow = || Error::Invalid("ASTC encoded mip size overflow");
        for level in 0..i.levels {
            let [w, h, d] = i.extent.map(|n| (n >> level).max(1));
            let row = u64::from(w.div_ceil(format.block[0])) * 16;
            let slice = row
                .checked_mul(h.div_ceil(format.block[1]).into())
                .ok_or_else(overflow)?;
            let layer = slice.checked_mul(d.into()).ok_or_else(overflow)?;
            mips.push(Mip {
                base: size,
                row,
                slice,
                layer,
            });
            size = size
                .checked_add(layer.checked_mul(i.layers.into()).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
        }
        Ok(Self {
            buffer: buffer(&image.0.ctx, size)?,
            mips,
        })
    }

    pub(crate) fn seed_barrier(&self) -> vk::BufferMemoryBarrier2<'static> {
        vk::BufferMemoryBarrier2::default()
            .buffer(self.handle())
            .offset(0)
            .size(self.buffer.size)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
    }

    pub(super) fn seed_packed(&mut self, packed: &Packed<'_>) -> Result<bool, Error> {
        Buffer::fill_new(&mut self.buffer, |out| {
            for part in packed.parts() {
                let m = &self.mips[part.region.level as usize];
                if part.bytes != m.layer {
                    return Err(Error::Invalid("packed ASTC plane extent"));
                }
                let offset = m.base + m.layer * u64::from(part.region.layer);
                packed.write(part, offset, out)?;
            }
            Ok(())
        })
    }

    /// Byte-tight mip-major array, with every encoded layer already packed
    /// by the same plane owner used for original compressed copies.
    pub(super) fn array_mips(&self, layers: u32) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
        self.mips.iter().map(move |m| {
            (
                self.buffer.address + m.base,
                m.row / 16,
                m.layer * u64::from(layers) / 16,
            )
        })
    }

    pub(super) fn blocks(&self, format: Format, r: TextureRegion) -> Result<Blocks, Error> {
        let m = &self.mips[r.level as usize];
        let [x, y, z] = r.offset;
        let [w, h, d] = r.extent;
        let [bw, bh] = format.block;
        let offset = m.base
            + m.layer * u64::from(r.layer)
            + m.slice * u64::from(z)
            + m.row * u64::from(y / bh)
            + u64::from(x / bw) * 16;
        let len = m.slice * u64::from(d - 1)
            + m.row * u64::from(h.div_ceil(bh) - 1)
            + u64::from(w.div_ceil(bw)) * 16;
        if len > self.buffer.size - offset {
            return Err(Error::Invalid("ASTC encoded rectangle exceeds plane"));
        }
        Ok(Blocks {
            span: Span {
                buffer: self.buffer.clone(),
                offset,
                len,
            },
            pitch: m.row,
            slice: m.slice,
        })
    }
}

impl Blocks {
    pub(crate) fn get(image: &Surface, format: Format, r: TextureRegion) -> Result<Self, Error> {
        r.prepare(image)?;
        let slot = &image.0.encoded;
        if slot.get().is_none() {
            let _ = slot.set(Plane::new(image, format)?);
        }
        slot.get().unwrap().blocks(format, r)
    }

    pub(super) fn capture(&self, source: Span, plan: &Plan) -> Copy {
        let mut regions: Vec<vk::BufferCopy> = Vec::new();
        let rows = plan.rows();
        for (index, (offset, size)) in plan.row_ranges().enumerate() {
            let i = index as u64;
            let src = source.offset + offset;
            let dst = self.span.offset + i / rows * self.slice + i % rows * self.pitch;
            if let Some(last) = regions.last_mut()
                && last.src_offset + last.size == src
                && last.dst_offset + last.size == dst
            {
                last.size += size;
            } else {
                regions.push(vk::BufferCopy {
                    src_offset: src,
                    dst_offset: dst,
                    size,
                });
            }
        }
        Copy {
            source,
            destination: self.span.clone(),
            regions,
        }
    }

    pub(super) fn download(&self, destination: Span, plan: &Plan) -> Copy {
        let mut copy = self.capture(destination, plan);
        std::mem::swap(&mut copy.source, &mut copy.destination);
        for r in &mut copy.regions {
            std::mem::swap(&mut r.src_offset, &mut r.dst_offset);
        }
        copy
    }
}

pub(super) struct Copy {
    pub source: Span,
    destination: Span,
    regions: Vec<vk::BufferCopy>,
}
impl Copy {
    pub fn record(&self, cmd: vk::CommandBuffer) {
        use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
        let barrier = |span: &Span, access| {
            vk::BufferMemoryBarrier2::default()
                .buffer(span.buffer.handle)
                .offset(span.offset)
                .size(span.len)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .src_stage_mask(P::ALL_COMMANDS)
                .src_access_mask(A::MEMORY_WRITE | A::MEMORY_READ)
                .dst_stage_mask(P::COPY)
                .dst_access_mask(access)
        };
        let before = [
            barrier(&self.source, A::TRANSFER_READ),
            barrier(&self.destination, A::TRANSFER_WRITE),
        ];
        let vk = &self.source.buffer.ctx.vk;
        unsafe {
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&before),
            );
            vk.cmd_copy_buffer(
                cmd,
                self.source.buffer.handle,
                self.destination.buffer.handle,
                &self.regions,
            );
        }
    }
}
