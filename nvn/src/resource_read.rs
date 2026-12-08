use crate::{
    Device, Error, PhysicalSlice, Readback, Surface, TextureRegion,
    allocation::{Buffer, Span},
};
use ash::vk;
use std::sync::Arc;

pub enum ReadResource {
    Buffer(PhysicalSlice),
    Texture {
        surface: Surface,
        region: TextureRegion,
    },
}

pub(crate) enum Source<'a> {
    Buffer(&'a PhysicalSlice),
    Texture(&'a Surface, TextureRegion),
}

enum Planned<'a> {
    Blocks(&'a Surface, TextureRegion),
    Buffer(&'a PhysicalSlice),
    Texture(&'a Surface, vk::BufferImageCopy),
}

impl Device {
    pub fn begin_read_resources(&mut self, sources: &[ReadResource]) -> Result<Readback, Error> {
        self.read_sources(sources.iter().map(|r| match r {
            ReadResource::Buffer(s) => Source::Buffer(s),
            ReadResource::Texture { surface, region } => Source::Texture(surface, *region),
        }))
    }

    pub(crate) fn read_sources<'a>(
        &mut self,
        sources: impl Iterator<Item = Source<'a>>,
    ) -> Result<Readback, Error> {
        let mut rows = Vec::with_capacity(sources.size_hint().0);
        let mut native = 0u64;
        let mut packed = 0u64;
        let mut shared_alignment = Some(4u64);
        for source in sources {
            let (plan, n, align) = match source {
                Source::Buffer(s) => (Planned::Buffer(s), s.size(), 1),
                Source::Texture(image, r) => {
                    if !Arc::ptr_eq(self.context(), &image.0.ctx) {
                        return Err(Error::WrongDevice);
                    }
                    if image.0.info.samples != 1
                        || !image
                            .0
                            .info
                            .usage
                            .contains(vk::ImageUsageFlags::TRANSFER_SRC)
                    {
                        return Err(Error::Invalid("texture not readable"));
                    }
                    let region = r.prepare(image)?;
                    (
                        if image.0.astc.is_some() {
                            Planned::Blocks(image, r)
                        } else {
                            Planned::Texture(image, region.copy)
                        },
                        region.size,
                        region.alignment,
                    )
                }
            };
            let offset = native
                .checked_next_multiple_of(align)
                .ok_or(Error::Invalid("readback offset overflow"))?;
            shared_alignment = shared_alignment
                .filter(|_| align.is_power_of_two())
                .map(|old| old.max(align));
            rows.push((plan, offset, packed, n));
            native = offset
                .checked_add(n)
                .ok_or(Error::Invalid("readback size overflow"))?;
            packed += n;
        }
        let align = if native == packed {
            shared_alignment.unwrap_or(0)
        } else {
            4
        };
        let stage = self.readbacks.take(self.context(), packed, align)?;
        let dst = stage.span().clone();
        let scratch = if native != packed {
            Some(Span {
                buffer: Buffer::new(self.context(), native, false)?,
                offset: 0,
                len: native,
            })
        } else {
            None
        };
        let target = scratch.clone().unwrap_or_else(|| dst.clone());
        let ctx = self.context().clone();
        let mut astc_reads = Vec::new();
        let mut image_copies = Vec::new();
        let mut buf_copies = Vec::new();
        for &(ref plan, offset, _, n) in &rows {
            match plan {
                Planned::Blocks(s, region) => {
                    let dst_slice = PhysicalSlice::private(target.slice(offset, n), true);
                    let (read, _) =
                        crate::astc::Read::prepare(&ctx, s, *region, &dst_slice, 0, 0)?;
                    astc_reads.push(((*s).clone(), read));
                }
                Planned::Buffer(s) => {
                    if n != 0 {
                        buf_copies.push(((*s).span.clone(), target.slice(offset, n)));
                    }
                }
                Planned::Texture(image, region) => {
                    image_copies.push(((*image).clone(), region.buffer_offset(target.offset + offset)));
                }
            }
        }
        self.record_direct(|r| {
            for (src, dst_span) in &buf_copies {
                r.copy_spans(src, dst_span)?;
            }
            for (s, read) in &astc_reads {
                r.record_astc_read(s, read)?;
            }
            for (image, copy) in &image_copies {
                r.copy_image_to_buffer_raw(image, &target, *copy)?;
            }
            if let Some(scratch) = &scratch {
                for &(_, offset, output, n) in &rows {
                    if n != 0 {
                        r.copy_spans(&scratch.slice(offset, n), &dst.slice(output, n))?;
                    }
                }
            }
            r.host_read_barrier(&dst)?;
            r.retain_readback(stage.clone());
            Ok(())
        })?;
        let ticket = self.flush_direct()?;
        Ok(Readback { stage, ticket })
    }
}
