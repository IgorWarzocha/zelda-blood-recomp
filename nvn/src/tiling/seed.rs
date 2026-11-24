//! Whole private images seeded from an original immutable packed capture.
mod strips;

use super::{record::buffer, workspace::TilingKernel};
use crate::{
    Error, Surface, TextureInfo, TextureRegion,
    allocation::{Buffer, Span},
    astc,
    guest_layout::{self as layout, Conversion, Layout, TexDesc},
    texture::{aspects, block_geometry},
};
use ash::vk::{self, AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};

// Direct ASTC writes need no detile scratch. Keep individual packed captures
// bounded independently of the producer's aggregate live-byte limit.
const ENCODED_LIMIT: u64 = 64 << 20;
// Private one-shot producers have their own scratch and lifetime credit.
// This is not the bounded workspace for ordered raw/image bridge commands.
pub(crate) const NATIVE_LIMIT: u64 = 64 << 20;
const STREAM_LIMIT: u64 = 512 << 20;

/// Byte-compatible whole-image input. Subresource expansion belongs to
/// actual use, not to the possibility of selecting a catalogue row.
pub(crate) struct Geometry {
    pub info: TextureInfo,
    desc: TexDesc,
    layout: Layout,
    emulated_astc: bool,
    limit: u64,
    aspect: vk::ImageAspectFlags,
    block: (u64, u32, u32),
    stride: u32,
}

pub(crate) struct Plan {
    parts: Vec<Part>,
    pub scratch: u64,
    pub encoded: u64,
    pub dense_bytes: u64,
    streamed: bool,
}

struct Part {
    region: TextureRegion,
    push: [u32; 16],
    scratch: u64,
    linear: Option<(u64, u32)>,
}

impl Geometry {
    pub fn admit(
        info: TextureInfo,
        desc: &TexDesc,
        geom: &Layout,
        bytes: usize,
        native_astc: bool,
    ) -> Result<Result<Self, &'static str>, Error> {
        let format = layout::format_info(desc.format)
            .map_err(|_| Error::Invalid("private seed texture format"))?;
        let aspect = aspects(info.format);
        if format.format != info.format
            || info.samples != 1
            || desc.samples > 1
            || info.levels != desc.level_count()
            || info.layers != geom.layers
            || !info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
            || format.expand_rgb
            || format.conversion != Conversion::None
            || aspect.as_raw().count_ones() != 1
        {
            return Ok(Err("representation"));
        }
        let emulated_astc = !native_astc && astc::Format::of(info.format).is_some();
        let limit = if emulated_astc {
            ENCODED_LIMIT
        } else {
            STREAM_LIMIT
        };
        if bytes as u64 != geom.size || geom.size == 0 || geom.size > limit {
            return Ok(Err("packed-size"));
        }
        let (block, bw, bh) = block_geometry(info.format, aspect)?;
        let stride = if desc.is_linear() {
            layout::linear_stride(desc).map_err(|_| Error::Invalid("private seed pitch"))?
        } else {
            0
        };
        Ok(Ok(Self {
            info,
            desc: *desc,
            layout: *geom,
            emulated_astc,
            limit,
            aspect,
            block: (block, bw, bh),
            stride,
        }))
    }

    pub fn plan(&self) -> Result<Result<Plan, &'static str>, Error> {
        let Self {
            info,
            ref desc,
            layout: geom,
            emulated_astc,
            limit,
            aspect,
            block: (block, bw, bh),
            stride,
        } = *self;
        let streamed = geom.size > NATIVE_LIMIT;
        let mut parts = Vec::new();
        let mut scratch = 0u64;
        let mut encoded = 0u64;
        let mut dense_bytes = 0u64;
        for layer in 0..info.layers {
            for level in 0..info.levels {
                let g = geom
                    .level_geometry(desc, level, layer)
                    .map_err(|_| Error::Invalid("private seed layout"))?;
                let extent = info
                    .extent
                    .map(|v| v.checked_shr(level).unwrap_or(0).max(1));
                let [w, h, d] = extent;
                if (u64::from(g.block.bytes), g.block.width, g.block.height) != (block, bw, bh)
                    || w.div_ceil(bw).checked_mul(g.block.bytes) != Some(g.row_bytes)
                    || h.div_ceil(bh) != g.rows
                    || d != g.slices
                    || g.tile_h > 15
                    || g.tile_d > 15
                    || g.tile_h + g.tile_d > 22
                    || g.row_bytes > u32::MAX - 63
                    || g.rows > u32::MAX - (8 << g.tile_h)
                    || (stride != 0 && (stride < g.row_bytes || d != 1))
                {
                    return Ok(Err("subresource-layout"));
                }
                let size = u64::from(g.row_bytes)
                    .checked_mul(g.rows.into())
                    .and_then(|n| n.checked_mul(d.into()))
                    .filter(|n| *n != 0 && *n <= limit);
                let Some(size) = size else {
                    return Ok(Err("dense-size"));
                };
                dense_bytes += size;
                // Each address component is monotone in its own coordinate.
                // Qualify the last byte and keep all GLSL uint arithmetic
                // within the original word-padded captured allocation.
                let end = if stride == 0 {
                    layout::block_linear_offset(
                        g.row_bytes - 1,
                        g.rows - 1,
                        g.slices - 1,
                        g.row_bytes,
                        g.rows,
                        g.tile_h,
                        g.tile_d,
                    )
                    .ok()
                } else {
                    Some(u64::from(g.rows - 1) * u64::from(stride) + u64::from(g.row_bytes - 1))
                };
                if end
                    .and_then(|end| g.base.checked_add(end))
                    .is_none_or(|end| end >= geom.size)
                {
                    return Ok(Err("packed-bounds"));
                }
                // Linear rows have no swizzle. When the Vulkan pitch is
                // representable in whole texel blocks, borrow the captured
                // bytes directly and never allocate or reread pixel scratch.
                let linear = (!emulated_astc
                    && stride != 0
                    && g.base.is_multiple_of(4)
                    && g.base.is_multiple_of(block)
                    && u64::from(stride).is_multiple_of(block))
                .then(|| {
                    (stride / block as u32)
                        .checked_mul(bw)
                        .filter(|w| stride <= i32::MAX as u32 && *w != 0)
                        .map(|width| (g.base, if stride == g.row_bytes { 0 } else { width }))
                })
                .flatten();
                let region = TextureRegion {
                    level,
                    layer,
                    aspects: aspect,
                    offset: [0; 3],
                    extent,
                };
                let push = [
                    g.base as u32,
                    g.row_bytes,
                    g.rows,
                    g.tile_h,
                    g.tile_d,
                    stride,
                    0,
                    0,
                    0,
                    g.row_bytes,
                    g.rows,
                    size as u32,
                    0,
                    0,
                    0,
                    u32::from((g.base | u64::from(g.row_bytes | stride)).is_multiple_of(4)),
                ];
                if streamed && linear.is_none() {
                    let Some(needed) = strips::split(region, bh, push, &mut parts) else {
                        return Ok(Err("strip-row-size"));
                    };
                    scratch = scratch.max(needed);
                    continue;
                }
                let at = if emulated_astc {
                    // Every invocation fully overwrites a distinct word in
                    // the original compressed subresource (16-byte blocks).
                    encoded += size;
                    if encoded > ENCODED_LIMIT {
                        return Ok(Err("dense-size"));
                    }
                    0
                } else if linear.is_none() {
                    let at = scratch.next_multiple_of(block * 4);
                    scratch = (at + size).next_multiple_of(4);
                    if scratch > NATIVE_LIMIT {
                        return Ok(Err("scratch-size"));
                    }
                    at
                } else {
                    0
                };
                parts.push(Part {
                    region,
                    scratch: at,
                    linear,
                    push,
                });
            }
        }
        if parts.is_empty() {
            return Ok(Err("empty"));
        }
        Ok(Ok(Plan {
            parts,
            scratch,
            encoded,
            dense_bytes,
            streamed,
        }))
    }

    pub fn copy_aspect(&self) -> vk::ImageAspectFlags {
        self.aspect
    }
}

impl Plan {
    pub fn strips(&self) -> usize {
        if self.streamed {
            self.parts
                .iter()
                .filter(|part| part.linear.is_none())
                .count()
        } else {
            0
        }
    }

    pub fn encoded_parts(&self) -> impl Iterator<Item = (TextureRegion, u64)> + '_ {
        self.parts.iter().map(|p| (p.region, u64::from(p.push[11])))
    }

    pub fn record_astc(
        &self,
        cmd: vk::CommandBuffer,
        image: &Surface,
        raw: &Span,
        kernel: &TilingKernel,
        decode: &astc::Payload,
        producer: u32,
    ) {
        kernel.bind_pipeline(cmd);
        for (part, address) in self.parts.iter().zip(decode.seed_addresses()) {
            kernel.addresses(cmd, &[raw.buffer.address + raw.offset, address, 0], [0; 2]);
            kernel.dispatch(cmd, part.push, part.push[11]);
        }
        image.0.barrier(cmd, true, P::COPY, A::TRANSFER_WRITE);
        // Decoder's exact encoded reads depend on the detile writes. Its
        // pixel strip is owned by this queue, not the graphics decoder.
        decode.record(image, cmd);
        release(image, cmd, producer);
    }

    pub fn record(
        &self,
        cmd: vk::CommandBuffer,
        image: &Surface,
        raw: &Span,
        detile: Option<(&Buffer, &TilingKernel)>,
        producer: u32,
    ) -> Result<(), Error> {
        let mut regions = Vec::new();
        if !self.streamed {
            regions.reserve(self.parts.len());
        }
        let mut linear = Vec::new();
        for part in &self.parts {
            if let Some((offset, pitch)) = part.linear {
                let mut copy = part.region.prepare(image)?.copy;
                copy.buffer_offset = raw.offset + offset;
                copy.buffer_row_length = pitch;
                linear.push(copy);
            } else if !self.streamed {
                let mut copy = part.region.prepare(image)?.copy;
                copy.buffer_offset = part.scratch;
                regions.push(copy);
            }
        }
        let i = &image.0;
        i.barrier(cmd, true, P::COPY, A::TRANSFER_WRITE);
        let d = &i.ctx.vk;
        if self.scratch != 0 && detile.is_none() {
            return Err(Error::Invalid("private seed missing detile scratch"));
        }
        if self.streamed
            && let Some((scratch, kernel)) = detile
        {
            strips::record(image, cmd, raw, scratch, kernel, &self.parts)?;
        } else if let Some((scratch, kernel)) = detile {
            kernel.bind_pipeline(cmd);
            for part in self.parts.iter().filter(|part| part.linear.is_none()) {
                kernel.addresses(
                    cmd,
                    &[
                        raw.buffer.address + raw.offset,
                        scratch.address + part.scratch,
                        0,
                    ],
                    [0; 2],
                );
                kernel.dispatch(cmd, part.push, part.push[11]);
            }
            let ready = [buffer(scratch.handle, 0, self.scratch)
                .src_stage_mask(P::COMPUTE_SHADER)
                .src_access_mask(A::SHADER_STORAGE_WRITE)
                .dst_stage_mask(P::COPY)
                .dst_access_mask(A::TRANSFER_READ)];
            unsafe {
                d.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&ready),
                );
                d.cmd_copy_buffer_to_image(cmd, scratch.handle, i.handle, L::GENERAL, &regions);
            }
        }
        unsafe {
            if !linear.is_empty() {
                d.cmd_copy_buffer_to_image(cmd, raw.buffer.handle, i.handle, L::GENERAL, &linear);
            }
        }
        release(image, cmd, producer);
        Ok(())
    }
}

fn release(image: &Surface, cmd: vk::CommandBuffer, producer: u32) {
    let i = &image.0;
    let foreign = producer != i.ctx.family;
    let visible = if foreign { P::NONE } else { P::ALL_COMMANDS };
    let access = if foreign {
        A::NONE
    } else {
        A::MEMORY_READ | A::MEMORY_WRITE
    };
    let images = [if foreign {
        handoff(image, producer)
    } else {
        i.shader_read_release()
    }
    .src_stage_mask(P::COPY)
    .src_access_mask(A::TRANSFER_WRITE)
    .dst_stage_mask(visible)
    .dst_access_mask(access)];
    let encoded = i.encoded.get().map(|plane| {
        let barrier = if foreign {
            encoded_handoff(image, plane, producer)
        } else {
            plane.seed_barrier()
        };
        barrier
            .src_stage_mask(P::COMPUTE_SHADER)
            .src_access_mask(A::SHADER_STORAGE_WRITE | A::SHADER_STORAGE_READ)
            .dst_stage_mask(visible)
            .dst_access_mask(access)
    });
    unsafe {
        i.ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default()
                .image_memory_barriers(&images)
                .buffer_memory_barriers(encoded.as_slice()),
        );
    }
}

pub(crate) fn encoded_handoff(
    image: &Surface,
    plane: &astc::Plane,
    producer: u32,
) -> vk::BufferMemoryBarrier2<'static> {
    plane
        .seed_barrier()
        .src_queue_family_index(producer)
        .dst_queue_family_index(image.0.ctx.family)
}

/// Identical image and subresource ranges for exclusive family handoff.
pub(crate) fn handoff(image: &Surface, producer: u32) -> vk::ImageMemoryBarrier2<'static> {
    image
        .0
        .shader_read_release()
        .src_queue_family_index(producer)
        .dst_queue_family_index(image.0.ctx.family)
        .src_stage_mask(P::NONE)
        .src_access_mask(A::NONE)
        .dst_stage_mask(P::NONE)
        .dst_access_mask(A::NONE)
}
