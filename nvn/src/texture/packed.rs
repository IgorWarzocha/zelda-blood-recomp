//! The original CPU capture is tiled. Produce dense bytes only in the final
//! mapped encoded plane or an actual transfer source, not in per-mip Vecs.
use super::{TextureInfo, aspects, payload_size};
use crate::{
    Error, Surface, TextureRegion,
    allocation::{Buffer, Span},
    context::Context,
    guest_layout::{self, Conversion, Layout, LevelGeometry, TexDesc},
};
use ash::vk;
use std::{mem::MaybeUninit, sync::Arc};

pub(crate) struct Packed<'a> {
    desc: &'a TexDesc,
    layout: &'a Layout,
    source: &'a [u8],
    parts: Vec<Part>,
    conversion: Convert,
    staged_bytes: u64,
    dense_bytes: u64,
}

pub(crate) struct Part {
    pub(crate) region: TextureRegion,
    pub(crate) bytes: u64,
    pub(crate) offset: u64,
    geometry: LevelGeometry,
    raw_bytes: usize,
}

#[derive(Clone, Copy)]
enum Convert {
    None,
    Expand(usize),
    Depth24,
}

impl<'a> Packed<'a> {
    pub(super) fn new(
        info: TextureInfo,
        desc: &'a TexDesc,
        layout: &'a Layout,
        source: &'a [u8],
    ) -> Result<Self, Error> {
        let format = guest_layout::format_info(desc.format)
            .map_err(|_| Error::Invalid("packed texture format"))?;
        let aspects = aspects(info.format);
        if info.format != format.format
            || info.samples != 1
            || desc.samples > 1
            || info.levels != desc.level_count()
            || info.layers != layout.layers
            || (source.len() as u64) < layout.size
            || aspects.as_raw().count_ones() != 1
            || !info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Invalid("packed texture upload usage or shape"));
        }
        let conversion = match (format.conversion, format.expand_rgb) {
            (Conversion::None, false) => Convert::None,
            (Conversion::None, true) => Convert::Expand(format.block.bytes as usize),
            (Conversion::Depth24ToFloat, false) => Convert::Depth24,
            _ => return Err(Error::Invalid("packed texture upload conversion")),
        };
        let mut parts = Vec::new();
        let mut staged_bytes = 0u64;
        let mut dense_bytes = 0u64;
        for layer in 0..info.layers {
            for level in 0..info.levels {
                let geometry = layout
                    .level_geometry(desc, level, layer)
                    .map_err(|_| Error::Invalid("packed texture level geometry"))?;
                let extent = info
                    .extent
                    .map(|n| n.checked_shr(level).unwrap_or(0).max(1));
                let bytes = payload_size(info.format, aspects, extent)?;
                let raw = u64::from(geometry.row_bytes)
                    .checked_mul(geometry.rows.into())
                    .and_then(|n| n.checked_mul(geometry.slices.into()))
                    .filter(|&n| n != 0)
                    .ok_or(Error::Invalid("packed texture level size"))?;
                let raw_bytes = usize::try_from(raw)
                    .map_err(|_| Error::Invalid("packed texture level size"))?;
                let converted = match conversion {
                    Convert::Expand(old) if matches!(old, 3 | 6 | 12) && raw_bytes % old == 0 => {
                        (raw / old as u64).checked_mul((old + old / 3) as u64)
                    }
                    Convert::Expand(_) => None,
                    Convert::Depth24 if !raw.is_multiple_of(4) => None,
                    Convert::Depth24 | Convert::None => Some(raw),
                };
                if converted != Some(bytes) {
                    return Err(Error::Invalid("packed and native texture payload differ"));
                }
                let offset = staged_bytes
                    .checked_next_multiple_of(16)
                    .ok_or(Error::Invalid("packed texture upload overflow"))?;
                staged_bytes = offset
                    .checked_add(bytes)
                    .ok_or(Error::Invalid("packed texture upload overflow"))?;
                dense_bytes += bytes;
                parts.push(Part {
                    region: TextureRegion {
                        level,
                        layer,
                        aspects,
                        offset: [0; 3],
                        extent,
                    },
                    bytes,
                    offset,
                    geometry,
                    raw_bytes,
                });
            }
        }
        Ok(Self {
            desc,
            layout,
            source,
            parts,
            conversion,
            staged_bytes,
            dense_bytes,
        })
    }

    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub(super) fn linear_copies(
        &self,
        image: &Surface,
        source: &Span,
    ) -> Result<Option<Vec<vk::BufferImageCopy>>, Error> {
        if !self.desc.is_linear() || !matches!(self.conversion, Convert::None) {
            return Ok(None);
        }
        let stride = guest_layout::linear_stride(self.desc)
            .map_err(|_| Error::Invalid("packed texture pitch"))?;
        let mut copies = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            let g = &part.geometry;
            let block = g.block.bytes;
            let start = source.offset + g.base;
            let end = g
                .base
                .checked_add(u64::from(g.rows - 1) * u64::from(stride))
                .and_then(|n| n.checked_add(g.row_bytes.into()));
            if g.slices != 1
                || stride < g.row_bytes
                || !stride.is_multiple_of(block)
                || !start.is_multiple_of(u64::from(block))
                || !start.is_multiple_of(4)
                || end.is_none_or(|end| end > self.source.len() as u64)
            {
                return Ok(None);
            }
            let mut copy = part.region.prepare(image)?.copy.buffer_offset(start);
            if stride != g.row_bytes {
                let Some(pitch) = (stride / block).checked_mul(g.block.width) else {
                    return Ok(None);
                };
                if stride > i32::MAX as u32 {
                    return Ok(None);
                }
                copy.buffer_row_length = pitch;
            }
            copies.push(copy);
        }
        Ok(Some(copies))
    }

    pub(crate) fn staged(&self, ctx: &Arc<Context>) -> Result<Span, Error> {
        let mut buffer = Buffer::new(ctx, self.staged_bytes, true)?;
        if !Buffer::fill_new(&mut buffer, |out| {
            for part in &self.parts {
                self.write(part, part.offset, out)?;
            }
            Ok(())
        })? {
            return Err(Error::Invalid("packed staging is not mapped"));
        }
        Ok(Span {
            buffer,
            offset: 0,
            len: self.staged_bytes,
        })
    }

    pub(crate) fn write(
        &self,
        part: &Part,
        offset: u64,
        allocation: &mut [MaybeUninit<u8>],
    ) -> Result<(), Error> {
        let end = offset
            .checked_add(part.bytes)
            .filter(|&n| n <= allocation.len() as u64)
            .ok_or(Error::Invalid(
                "packed texture destination exceeds allocation",
            ))?;
        let out = &mut allocation[offset as usize..end as usize];
        if matches!(self.conversion, Convert::None) {
            self.detile(part, out)?;
            return Ok(());
        }
        // Conversion consumes the original words; keep that scratch cached
        // rather than reading the final Vulkan write-combined mapping.
        let mut scratch = Vec::with_capacity(part.raw_bytes);
        let dense = self.detile(part, &mut scratch.spare_capacity_mut()[..part.raw_bytes])?;
        match self.conversion {
            Convert::Depth24 => {
                for (src, dst) in dense.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                    let depth = u32::from_le_bytes(src.try_into().unwrap()) & 0x00ff_ffff;
                    dst.write_copy_of_slice(&(depth as f32 / 16_777_215.0).to_le_bytes());
                }
            }
            Convert::Expand(old) => {
                let pad = old / 3;
                for (src, dst) in dense.chunks_exact(old).zip(out.chunks_exact_mut(old + pad)) {
                    dst[..old].write_copy_of_slice(src);
                    dst[old..].write_copy_of_slice(&[0; 4][..pad]);
                }
            }
            Convert::None => unreachable!(),
        }
        Ok(())
    }

    fn detile<'out>(
        &self,
        part: &Part,
        dst: &'out mut [MaybeUninit<u8>],
    ) -> Result<&'out [u8], Error> {
        self.layout
            .detile_dense(self.desc, &part.geometry, self.source, dst)
            .map_err(|_| Error::Invalid("packed texture detile"))
    }

    pub(super) fn trace(&self, image: &Surface, format: vk::Format, route: &'static str) {
        platform::frame_trace::event(
            "nvn_texture_initial_prepared",
            format_args!(
                "image={:x} format={} astc={} bytes={} route={route} packed_bytes={} dense_bytes={} parts={} conversion={}",
                image.identity(),
                format.as_raw(),
                image.0.astc.is_some(),
                image.allocation_bytes(),
                self.source.len(),
                self.dense_bytes,
                self.parts.len(),
                !matches!(self.conversion, Convert::None),
            ),
        );
    }
}
