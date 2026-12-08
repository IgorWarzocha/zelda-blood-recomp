use crate::{
    Error, PhysicalSlice, Surface, TextureRegion,
    allocation::Span,
    context::Context,
    region::TransferRegions,
    texture::{aspects, block_geometry},
};
use ash::vk;
use std::sync::Arc;

pub(crate) enum CopyBufferOp {
    Regions(TransferRegions),
    AstcRead(crate::astc::Read),
    AstcDecode(crate::astc::Decode),
}

impl ImageCopy {
    pub(crate) fn prepare_buffer_copy(
        ctx: &Arc<Context>,
        astc: &crate::astc::Decoder,
        image: &Surface,
        region: TextureRegion,
        buffer: &PhysicalSlice,
        row_bytes: u64,
        image_bytes: u64,
        download: bool,
    ) -> Result<(CopyBufferOp, Vec<Span>), Error> {
        let i = &image.0;
        if i.astc.is_some() {
            if download {
                let (read, span) =
                    crate::astc::Read::prepare(ctx, image, region, buffer, row_bytes, image_bytes)?;
                return Ok((CopyBufferOp::AstcRead(read), vec![span]));
            }
            let (decode, span) = crate::astc::Decode::prepare_buffer(
                ctx, astc, image, region, buffer, row_bytes, image_bytes,
            )?;
            return Ok((CopyBufferOp::AstcDecode(decode), vec![span]));
        }
        if !Arc::ptr_eq(ctx, &i.ctx) {
            return Err(Error::WrongDevice);
        }
        let usage = if download {
            vk::ImageUsageFlags::TRANSFER_SRC
        } else {
            vk::ImageUsageFlags::TRANSFER_DST
        };
        if i.info.samples != 1 || !i.info.usage.contains(usage) {
            return Err(Error::Invalid("buffer/image copy usage"));
        }
        let mut r = region.prepare(image)?;
        let (block, w, h) = block_geometry(i.format, region.aspects)?;
        let [wide, high, deep] = region.extent;
        let rows = u64::from(high.div_ceil(h));
        let tight = u64::from(wide.div_ceil(w)) * block;
        let row = if row_bytes == 0 { tight } else { row_bytes };
        if row < tight || row % block != 0 {
            return Err(Error::Invalid("invalid texture copy row pitch"));
        }
        let dense = row
            .checked_mul(rows)
            .ok_or(Error::Invalid("image pitch overflow"))?;
        let pitch = if image_bytes == 0 { dense } else { image_bytes };
        if pitch < dense || pitch % row != 0 {
            return Err(Error::Invalid("invalid texture copy image pitch"));
        }
        let len = pitch
            .checked_mul(u64::from(deep - 1))
            .and_then(|n| n.checked_add(dense - row + tight))
            .ok_or(Error::Invalid("buffer/image copy footprint"))?;
        let source = buffer.slice(0, len)?;
        if source.span.offset % r.alignment != 0 {
            return Err(Error::Invalid("buffer/image offset alignment"));
        }
        if row != tight {
            r.copy.buffer_row_length = u32::try_from(row / block)
                .ok()
                .and_then(|n| n.checked_mul(w))
                .ok_or(Error::Invalid("Vulkan row length overflow"))?;
        }
        if pitch != dense {
            r.copy.buffer_image_height = u32::try_from(pitch / row)
                .ok()
                .and_then(|n| n.checked_mul(h))
                .ok_or(Error::Invalid("Vulkan image height overflow"))?;
        }
        let mut ranges = Vec::new();
        let mut spans = Vec::new();
        if row == tight && pitch == dense {
            spans.push(source.span.clone());
        } else {
            for z in 0..u64::from(deep) {
                for y in 0..rows {
                    let offset = z * pitch + y * row;
                    TransferRegions::push_run(&mut ranges, offset, offset + tight);
                    spans.push(source.span.slice(offset, tight));
                }
            }
        }
        r.copy.buffer_offset = source.span.offset;
        Ok((
            CopyBufferOp::Regions(TransferRegions {
                image: image.clone(),
                buffer: source.span,
                ranges,
                read: download,
                regions: vec![r.copy],
            }),
            spans,
        ))
    }

    pub(crate) fn prepare_image_copy(
        ctx: &Arc<Context>,
        astc: &crate::astc::Decoder,
        src: &Surface,
        from: TextureRegion,
        dst: &Surface,
        to: TextureRegion,
    ) -> Result<Self, Error> {
        if !Arc::ptr_eq(ctx, &src.0.ctx) || !Arc::ptr_eq(ctx, &dst.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let a = from.prepare(src)?.copy;
        let b = to.prepare(dst)?.copy;
        let astc_flag = src.0.astc.is_some() || dst.0.astc.is_some();
        let same_format = if astc_flag {
            src.0.astc.is_some() && dst.0.astc.is_some() && src.0.info.format == dst.0.info.format
        } else {
            src.0.format == dst.0.format
        };
        if !same_format
            || src.0.info.samples != dst.0.info.samples
            || from.aspects != to.aspects
            || !src.0.info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || !dst.0.info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Invalid("incompatible image copy"));
        }
        if Arc::ptr_eq(&src.0, &dst.0)
            && from.level == to.level
            && from.layer == to.layer
            && (0..3).all(|i| {
                from.offset[i] < to.offset[i] + to.extent[i]
                    && to.offset[i] < from.offset[i] + from.extent[i]
            })
        {
            return Err(Error::Invalid("overlapping image copy"));
        }
        let command = if let (Some(src_format), Some(dst_format)) = (src.0.astc, dst.0.astc) {
            Command::Blocks(Arc::new(crate::astc::Read::move_astc(
                ctx, astc, src, from, src_format, dst, to, dst_format,
            )?))
        } else if from.extent == to.extent {
            Command::Copy(
                vk::ImageCopy::default()
                    .src_offset(a.image_offset)
                    .src_subresource(a.image_subresource)
                    .dst_offset(b.image_offset)
                    .dst_subresource(b.image_subresource)
                    .extent(a.image_extent),
            )
        } else {
            let features = unsafe {
                ctx.instance
                    .get_physical_device_format_properties(ctx.physical, src.0.format)
            }
            .optimal_tiling_features;
            if src.0.info.samples != 1
                || src.0.info.kind != dst.0.info.kind
                || !features
                    .contains(vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::BLIT_DST)
            {
                return Err(Error::Invalid("unsupported scaled image blit"));
            }
            Command::Blit(
                vk::ImageBlit::default()
                    .src_subresource(a.image_subresource)
                    .src_offsets(offsets(from)?)
                    .dst_subresource(b.image_subresource)
                    .dst_offsets(offsets(to)?),
            )
        };
        Ok(Self {
            src: src.clone(),
            dst: dst.clone(),
            from,
            to,
            command,
        })
    }
}
fn offsets(r: TextureRegion) -> Result<[vk::Offset3D; 2], Error> {
    let xyz = |end: bool| -> Result<vk::Offset3D, Error> {
        let axis = |i: usize| {
            i32::try_from(r.offset[i] + if end { r.extent[i] } else { 0 })
                .map_err(|_| Error::Invalid("image blit offset overflow"))
        };
        Ok(vk::Offset3D {
            x: axis(0)?,
            y: axis(1)?,
            z: axis(2)?,
        })
    };
    Ok([xyz(false)?, xyz(true)?])
}

/// VK_KHR_maintenance8 depth/color size-compatible copy pairs, matching
/// RADV radv_get_compat_color_ds_format. Combined depth/stencil never reaches
/// here: alias regions are single-aspect.
fn depth_color_pair(depth: vk::Format, color: vk::Format) -> bool {
    use vk::Format as F;
    match depth {
        F::D32_SFLOAT => matches!(color, F::R32_SFLOAT | F::R32_UINT | F::R32_SINT),
        F::D16_UNORM => matches!(
            color,
            F::R16_UNORM | F::R16_SNORM | F::R16_UINT | F::R16_SINT | F::R16_SFLOAT
        ),
        _ => false,
    }
}
#[derive(Clone)]
enum Command {
    Blocks(Arc<crate::astc::Decode>),
    Copy(vk::ImageCopy),
    Replica(vk::ImageCopy),
    Blit(vk::ImageBlit),
}
#[derive(Clone)]
pub(crate) struct ImageCopy {
    pub src: Surface,
    pub dst: Surface,
    pub from: TextureRegion,
    pub to: TextureRegion,
    command: Command,
}

/// A native representation copy, qualified from the original surfaces and
/// their identical texel coordinates. The ordered owner still proves that
/// every requested byte belongs to src at this occurrence.
pub struct ImageReplica(ImageCopy);

impl ImageReplica {
    pub fn qualify(
        from: (&Surface, &PhysicalSlice, &crate::tiling::Region),
        to: (&Surface, &PhysicalSlice, &crate::tiling::Region),
    ) -> Option<Self> {
        Self::qualify_checked(from, to).ok()
    }

    pub fn qualify_checked(
        (src, src_raw, from): (&Surface, &PhysicalSlice, &crate::tiling::Region),
        (dst, dst_raw, to): (&Surface, &PhysicalSlice, &crate::tiling::Region),
    ) -> Result<Self, &'static str> {
        let a = &src.0;
        let b = &dst.0;
        if Arc::ptr_eq(a, b) || !Arc::ptr_eq(&a.ctx, &b.ctx) {
            return Err("other");
        }
        // Same-format single-aspect depth copies, size-compatible color copies
        // and maintenance8 depth<->color bit copies need no reinterpretation.
        // Their original layout must still match every coordinate and byte
        // through the same physical base.
        let (src_aspect, dst_aspect) = (from.aspect(), to.aspect());
        let single = |x| x == vk::ImageAspectFlags::COLOR || x == vk::ImageAspectFlags::DEPTH;
        if !single(src_aspect) || !single(dst_aspect) {
            return Err("aspect");
        }
        // VK_KHR_maintenance8 permits DEPTH<->COLOR vkCmdCopyImage only for
        // its size-compatible pairs. RADV radv_get_compat_color_ds_format
        // is UNREACHABLE for any other color format, so the table is exact.
        let cross = src_aspect != dst_aspect;
        let (depth, color) = if src_aspect == vk::ImageAspectFlags::DEPTH {
            (a.format, b.format)
        } else {
            (b.format, a.format)
        };
        if cross && (!a.ctx.caps.dynamic_texture_offsets || !depth_color_pair(depth, color)) {
            return Err("aspect");
        }
        if a.info.kind != b.info.kind {
            return Err("kind");
        }
        if a.info.samples != 1
            || b.info.samples != 1
            || a.astc.is_some()
            || b.astc.is_some()
            || !a.info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || !b.info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err("other");
        }
        // Vulkan vkCmdCopyImage (verified against Mesa RADV radv_meta_copy.c)
        // copies raw texel blocks bit-for-bit for size-compatible COLOR formats
        // with matching block dimensions; Region::new already guarantees
        // `!expand_rgb && conversion == None`. Keep strict format equality for
        // DEPTH. A cross-aspect pair was qualified by the exact table above.
        let a_info = from.format_info();
        let b_info = to.format_info();
        let format_ok = a_info.format == a.format
            && b_info.format == b.format
            && (cross
                || a.format == b.format
                || (src_aspect == vk::ImageAspectFlags::COLOR
                    && !a_info.depth
                    && !a_info.stencil
                    && !b_info.depth
                    && !b_info.stencil
                    && from.same_block(to)));
        if !format_ok {
            return Err("format");
        }
        let src_addr = src_raw.address().checked_add(from.base());
        let dst_addr = dst_raw.address().checked_add(to.base());
        if !Arc::ptr_eq(&src_raw.span.buffer, &dst_raw.span.buffer)
            || src_addr.is_none()
            || src_addr != dst_addr
        {
            return Err("addr");
        }
        if !from.same_layout(to) {
            return Err("layout");
        }
        let from = from.texture_region();
        let to = to.texture_region();
        let source = from.prepare(src).map_err(|_| "other")?.copy;
        let destination = to.prepare(dst).map_err(|_| "other")?.copy;
        let region = vk::ImageCopy::default()
            .src_offset(source.image_offset)
            .src_subresource(source.image_subresource)
            .dst_offset(destination.image_offset)
            .dst_subresource(destination.image_subresource)
            .extent(source.image_extent);
        Ok(Self(ImageCopy {
            src: src.clone(),
            dst: dst.clone(),
            from,
            to,
            command: Command::Replica(region),
        }))
    }

    pub(crate) fn copy(&self) -> &ImageCopy {
        &self.0
    }
}

impl ImageCopy {
    pub(crate) fn replica_region(&self) -> Option<vk::ImageCopy> {
        match self.command {
            Command::Replica(region) => Some(region),
            _ => None,
        }
    }

    pub(crate) fn retained_replica(&self) -> bool {
        matches!(self.command, Command::Replica(_))
    }

    pub(crate) fn timing_label(&self) -> String {
        let mode = match self.command {
            Command::Replica(_) => "replica",
            Command::Copy(_) => "direct",
            Command::Blit(_) => "blit",
            Command::Blocks(_) => "blocks",
        };
        let [w, h, d] = self.to.extent;
        let bytes = crate::texture::block_geometry(self.dst.0.format, self.to.aspects)
            .map(|(block, bw, bh)| {
                u64::from(w.div_ceil(bw)) * u64::from(h.div_ceil(bh)) * u64::from(d) * block
            })
            .unwrap_or(0);
        format!("{mode}:{w}x{h}:{:?}:{bytes}B", self.dst.0.format)
    }

    pub fn record(&self, cmd: vk::CommandBuffer) {
        let stage = match self.command {
            Command::Blocks(ref blocks) => return blocks.record(cmd),
            Command::Copy(_) | Command::Replica(_) => vk::PipelineStageFlags2::COPY,
            Command::Blit(_) => vk::PipelineStageFlags2::BLIT,
        };
        let [mut source, destination] = [
            (&self.src.0, self.from, vk::AccessFlags2::TRANSFER_READ),
            (&self.dst.0, self.to, vk::AccessFlags2::TRANSFER_WRITE),
        ]
        .map(|(image, region, access)| {
            image.barrier_info(
                false,
                stage,
                access,
                vk::ImageSubresourceRange::default()
                    // Combined depth/stencil does not need separate layouts.
                    .aspect_mask(aspects(image.format))
                    .base_mip_level(region.level)
                    .level_count(1)
                    .base_array_layer(region.layer)
                    .layer_count(1),
            )
        });
        // The barriers precede one action. A disjoint self-copy can read and
        // write the same subresource, which needs both destination accesses.
        let same = source.image == destination.image
            && self.from.level == self.to.level
            && self.from.layer == self.to.layer;
        if same {
            source.dst_access_mask |= destination.dst_access_mask;
        }
        let barriers = [source, destination];
        let barriers = &barriers[..if same { 1 } else { 2 }];
        let src = self.src.0.handle;
        let dst = self.dst.0.handle;
        let gpu = &self.src.0.ctx.vk;
        let layout = vk::ImageLayout::GENERAL;
        unsafe {
            gpu.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(barriers),
            );
            match self.command {
                Command::Blocks(_) => unreachable!(),
                Command::Copy(r) | Command::Replica(r) => {
                    gpu.cmd_copy_image(cmd, src, layout, dst, layout, &[r])
                }
                Command::Blit(r) => {
                    gpu.cmd_blit_image(cmd, src, layout, dst, layout, &[r], vk::Filter::NEAREST)
                }
            }
        }
    }
}
