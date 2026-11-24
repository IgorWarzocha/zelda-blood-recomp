use crate::{
    Device, Error, PhysicalSlice, Program, Readback, Surface, TextureRegion,
    allocation::{Buffer, Span},
    commands::Op,
    readback::Release,
    region::TransferRegions,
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
        self.begin_read_resources_after(&[], sources)
    }

    pub fn begin_read_resources_after(
        &mut self,
        prefix: &[Program],
        sources: &[ReadResource],
    ) -> Result<Readback, Error> {
        self.read_sources_after(
            prefix,
            sources.iter().map(|r| match r {
                ReadResource::Buffer(s) => Source::Buffer(s),
                ReadResource::Texture { surface, region } => Source::Texture(surface, *region),
            }),
        )
    }
    pub(crate) fn read_sources<'a>(
        &mut self,
        sources: impl Iterator<Item = Source<'a>>,
    ) -> Result<Readback, Error> {
        self.read_sources_after(&[], sources)
    }

    fn read_sources_after<'a>(
        &mut self,
        prefix: &[Program],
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
        // A non-power-of-two image block alignment still gets the former
        // zero-based binding. If we repack from scratch only byte copies
        // touch the host-visible slice.
        let align = if native == packed {
            shared_alignment.unwrap_or(0)
        } else {
            4
        };
        let stage = self.readbacks.take(self.context(), packed, align)?;
        let dst = stage.span();
        let scratch = if native != packed {
            Some(Span {
                buffer: Buffer::new(self.context(), native, false)?,
                offset: 0,
                len: native,
            })
        } else {
            None
        };
        let list = self.compile(|r| {
            let target = scratch.as_ref().unwrap_or(dst);
            let mut image_group: Option<TransferRegions> = None;
            for (plan, offset, _, n) in &rows {
                match plan {
                    Planned::Blocks(s, region) => {
                        r.export_astc(
                            s,
                            *region,
                            &PhysicalSlice::private(target.slice(*offset, *n), true),
                            0,
                            0,
                        )?;
                    }
                    Planned::Buffer(s) => {
                        r.attach(s, true, false, false)?;
                        r.ops.push(Op::Copy {
                            origin: crate::commands::CopyOrigin::Helper,
                            src: s.span.clone(),
                            dst: target.slice(*offset, *n),
                        });
                    }
                    Planned::Texture(image, region) => {
                        if image_group
                            .as_ref()
                            .is_some_and(|g| !Arc::ptr_eq(&g.image.0, &image.0))
                        {
                            r.ops.push(Op::Regions(image_group.take().unwrap()))
                        }
                        let group = image_group.get_or_insert_with(|| TransferRegions {
                            image: (*image).clone(),
                            buffer: target.clone(),
                            ranges: Vec::new(),
                            read: true,
                            regions: vec![],
                        });
                        TransferRegions::push_run(&mut group.ranges, *offset, *offset + *n);
                        group.regions.push(region.buffer_offset(target.offset + *offset));
                    }
                }
            }
            if let Some(group) = image_group {
                r.ops.push(Op::Regions(group))
            }
            if let Some(scratch) = &scratch {
                for (_, offset, output, n) in rows {
                    r.ops.push(Op::Copy {
                        origin: crate::commands::CopyOrigin::Helper,
                        src: scratch.slice(offset, n),
                        dst: dst.slice(output, n),
                    })
                }
            }
            r.ops.push(Op::HostRead(Release::Leased(stage.clone())));
            Ok(())
        })?;
        let ticket = if prefix.is_empty() {
            self.submit(&[list])?
        } else {
            let mut batch = Vec::with_capacity(prefix.len() + 1);
            batch.extend_from_slice(prefix);
            batch.push(list);
            self.submit(&batch)?
        };
        Ok(Readback { stage, ticket })
    }
}
