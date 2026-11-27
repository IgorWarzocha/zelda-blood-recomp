//! GPU-only transfers between a proven image region and its raw NVN alias.
pub(crate) mod capture;
mod detile_run;
mod islands;
mod linear;
mod mask_trace;
mod packed;
mod raw;
mod record;
mod region;
pub(crate) mod seed;
mod window;
mod workspace;

pub use capture::{PackedSeed, PackedSeedReservation};
pub(crate) use detile_run::DetileRun;
pub use region::Region;
pub(crate) use workspace::{Cache, Workspace};

use crate::{
    Error, PhysicalSlice, Recorder, Surface, TextureRegion, allocation::Span, commands::Op,
    texture::block_geometry,
};
use ash::vk;
use region::{intersection, merge};
use std::{ops::Range, sync::Arc};

pub(crate) struct Transfer {
    addresses: [u64; 3],
    workspace: Arc<Workspace>,
    image: Surface,
    raw: Span,
    raw_runs: Vec<Range<u64>>,
    copy_alignment: u64,
    packed_end: u64,
    _mask: Option<Span>,
    chunks: Vec<Dispatch>,
    reverse: bool,
}

struct Dispatch {
    raw_address: u64,
    region: TextureRegion,
    target: Target,
    push: [u32; 16],
    size: u32,
    masked: bool,
}

enum Target {
    Copy(vk::BufferImageCopy),
    Encoded {
        blocks: crate::astc::Blocks,
        strides: [u32; 2],
        decode: Option<crate::astc::Decode>,
    },
}

#[derive(PartialEq)]
enum FootprintOwner {
    Recording,
    OrderedAliasPlan,
}

impl Transfer {
    pub fn image(&self) -> &Surface {
        &self.image
    }

    /// Actual image rectangles copied; the boolean is an unconditional image
    /// overwrite. Masked detile reads those rectangles to preserve stale lanes.
    pub fn regions(&self) -> impl Iterator<Item = (TextureRegion, bool)> + '_ {
        self.chunks
            .iter()
            .map(|c| (c.region, !self.reverse && !c.masked))
    }

    pub fn to_image(&self) -> bool {
        !self.reverse
    }

    pub(crate) fn diagnostic(&self) -> String {
        let image = &self.image.0;
        let first = self.chunks[0].region;
        let [w, h, d] = image.info.extent;
        let [x, y, z] = first.extent;
        let bytes: u64 = self.chunks.iter().map(|c| u64::from(c.size)).sum();
        let masked = self.chunks.iter().filter(|c| c.masked).count();
        let chunks = self.chunks.len();
        format!(
            "image={:x}:{w}x{h}x{d}:{:?}:samples{} first_region={x}x{y}x{z}:mip{}:layer{} chunks={chunks} masked_chunks={masked} dense_bytes={bytes} packed={}",
            self.image.identity(),
            image.format,
            image.info.samples,
            first.level,
            first.layer,
            self.packed_end != 0 && chunks > 1,
        )
    }
}

impl Recorder<'_> {
    /// Read an image rectangle into the caller's raw texture allocation. A
    /// mask is allocation-relative, preserves all other bytes, and owns no
    /// alignment padding. The resource owner must prove current authority.
    pub fn retile(
        &mut self,
        image: &Surface,
        raw: &PhysicalSlice,
        region: &Region,
        surviving: Option<&[Range<u64>]>,
    ) -> Result<(), Error> {
        self.tile_transfer(
            image,
            raw,
            region,
            surviving,
            true,
            FootprintOwner::Recording,
        )
    }

    /// Upload the authoritative raw bytes, preserving old image lanes when
    /// the mask cuts through an otherwise whole Vulkan copy block.
    pub fn detile(
        &mut self,
        raw: &PhysicalSlice,
        image: &Surface,
        region: &Region,
        authoritative: Option<&[Range<u64>]>,
    ) -> Result<(), Error> {
        self.tile_transfer(
            image,
            raw,
            region,
            authoritative,
            false,
            FootprintOwner::Recording,
        )
    }

    pub(crate) fn insert_alias(&mut self, t: &crate::AliasTransfer<'_>) -> Result<(), Error> {
        if let Some(replica) = t.replica {
            return self.replicate_image(replica);
        }
        if !t.raw.is_pool_slice() {
            return Err(Error::Invalid("alias transfer needs a retained pool slice"));
        }
        self.tile_transfer(
            t.image,
            t.raw,
            t.region,
            Some(t.mask),
            t.to_raw,
            FootprintOwner::OrderedAliasPlan,
        )
    }

    fn tile_transfer(
        &mut self,
        image: &Surface,
        raw: &PhysicalSlice,
        region: &Region,
        authority: Option<&[Range<u64>]>,
        reverse: bool,
        footprint: FootprintOwner,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.ctx, &image.0.ctx) || !Arc::ptr_eq(self.ctx, &raw.span.buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        if authority.is_some_and(|a| {
            a.iter().any(Range::is_empty) || a.windows(2).any(|w| w[0].end > w[1].start)
        }) {
            return Err(Error::Invalid(
                "GPU alias authority ranges must be sorted and disjoint",
            ));
        }
        // Intersect against actual texel runs, never the enclosing storage box.
        let intersection = authority
            .filter(|a| *a != region.ranges())
            .map(|a| merge(intersection(region.ranges(), a)));
        let exact = intersection.as_deref().unwrap_or_else(|| region.ranges());
        if exact.is_empty() {
            return Ok(());
        }
        if reverse && !raw.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        let masked = intersection
            .as_ref()
            .is_some_and(|r| r.as_slice() != region.ranges());
        let required = if reverse {
            vk::ImageUsageFlags::TRANSFER_SRC
        } else {
            vk::ImageUsageFlags::TRANSFER_DST
        };
        let info = image.0.info;
        let b = region.geometry.block;
        let expected = (u64::from(b.bytes), b.width, b.height);
        if info.format != region.format.format
            || info.samples != 1
            || !info.usage.contains(required)
            || block_geometry(info.format, region.aspect())? != expected
        {
            eprintln!(
                "nvn: alias transfer rejected direction={} logical={:?} native={:?} layout={:?} block={expected:?} samples={} usage={:?} required={required:?} region={:?} masked={masked} spans={} bytes={}",
                if reverse {
                    "image-to-raw"
                } else {
                    "raw-to-image"
                },
                info.format,
                image.0.format,
                region.format.format,
                info.samples,
                info.usage,
                (
                    region.image.level,
                    region.image.layer,
                    region.image.offset,
                    region.image.extent
                ),
                exact.len(),
                exact.iter().map(|r| r.end - r.start).sum::<u64>()
            );
            return Err(Error::Invalid(
                "GPU alias tiling cannot reinterpret this image representation",
            ));
        }
        let last = exact.last().unwrap().end;
        if last > raw.size() {
            return Err(Error::Invalid("GPU alias exceeds retained physical slice"));
        }
        // Byte-identical pitched images can be copied directly. There is no
        // reason to dispatch a tiling kernel or seed conversion scratch.
        if let Some(copy) = linear::qualify(image, raw, region, exact, reverse) {
            if footprint == FootprintOwner::Recording {
                for r in exact {
                    self.attach(
                        &raw.slice(r.start, r.end - r.start)?,
                        !reverse,
                        reverse,
                        reverse,
                    )?;
                }
            }
            self.ops.push(Op::Regions(copy));
            return Ok(());
        }
        let g = region.geometry;
        let buffer = &raw.span.buffer;
        let base = raw.span.offset + g.base;
        let first = raw.span.offset + exact[0].start;
        let aligned = first & !3;
        let end = (raw.span.offset + last)
            .checked_next_multiple_of(4)
            .ok_or(Error::Invalid("GPU alias address end"))?;
        if end > buffer.size || end - aligned > u64::from(u32::MAX - 3) {
            return Err(Error::Invalid(
                "GPU alias exceeds rebased 32-bit byte window",
            ));
        }
        // Determine actual conversion rectangles before allocating a mask or
        // requiring an old-image read. A partial subresource can still wholly
        // overwrite one or more of its individual conversion rectangles.
        let trace = masked && platform::frame_trace::event_enabled("nvn_tile_alias_window");
        let mut previous_bytes = 0u64;
        let mut issued_bytes = 0u64;
        let mut seed_bytes_avoided = 0u64;
        let mut island_rects = 0;
        let mut island_envelope = 0;
        let mut island_bytes = 0;
        let can_split = if reverse {
            base.is_multiple_of(4) && image.0.astc.is_none()
        } else {
            info.format == vk::Format::D32_SFLOAT
        };
        let texel_islands = !reverse && base.is_multiple_of(4);
        let mut windows = Vec::with_capacity(region.chunks.len());
        for chunk in &region.chunks {
            let Some((window, partial)) = window::Window::select(region, chunk, exact, masked)
            else {
                continue;
            };
            if trace {
                previous_bytes += u64::from(chunk.size);
            }
            if partial
                && can_split
                && let Some(rects) = islands::windows(region, &window, exact, texel_islands)
            {
                island_rects = rects.len();
                if trace {
                    island_envelope = u64::from(window.size);
                    island_bytes = rects.iter().map(|r| u64::from(r.size)).sum();
                    if !reverse {
                        seed_bytes_avoided += island_envelope;
                    }
                    issued_bytes += island_bytes;
                }
                windows.extend(rects.into_iter().map(|r| (r, false)));
                continue;
            }
            if partial && !reverse && info.format == vk::Format::D32_SFLOAT {
                mask_trace::depth(image, raw, region, &window, exact);
            }
            if trace {
                issued_bytes += u64::from(window.size);
                if !partial && !reverse && image.0.astc.is_none() {
                    seed_bytes_avoided += u64::from(window.size);
                }
            }
            windows.push((window, partial));
        }
        let any_masked = windows.iter().any(|(_, partial)| *partial);
        if !reverse && any_masked && !info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC) {
            return Err(Error::Invalid(
                "masked GPU alias requires original image contents",
            ));
        }
        let masks = if any_masked {
            let mut bytes = Vec::with_capacity(exact.len() * 8);
            for run in exact {
                for at in [run.start, run.end] {
                    let at = (raw.span.offset + at - aligned) as u32;
                    bytes.extend_from_slice(&at.to_le_bytes());
                }
            }
            Some(self.uploads.capture(self.ctx, &bytes)?)
        } else {
            None
        };
        let workspace = self.tiling.get(self.ctx)?;
        let mut chunks = Vec::with_capacity(windows.len());
        let mut packed_end = 0;
        for (c, masked) in windows {
            let prepared = c.image.prepare(image)?;
            debug_assert_eq!(prepared.size, u64::from(c.size));
            let [x, y, z] = c.origin;
            // The device address starts at the first admitted word, possibly
            // after the mip base. GLSL uint arithmetic rebases the calculated
            // addresses modulo 2^32; only proven in-window bytes are used.
            let base = (base as u32).wrapping_sub(aligned as u32);
            let aligned = (base | x | c.row | region.stride).is_multiple_of(4);
            chunks.push(Dispatch {
                raw_address: buffer.address + (first & !3),
                region: c.image,
                target: match image.0.astc {
                    Some(format) => {
                        let blocks = crate::astc::Blocks::get(image, format, c.image)?;
                        let word = |n: u64| {
                            u32::try_from(n / 4)
                                .map_err(|_| Error::Invalid("ASTC alias word index"))
                        };
                        word(blocks.span.len - 1)?;
                        let strides = [word(blocks.pitch)?, word(blocks.slice)?];
                        let decode = (!reverse)
                            .then(|| self.astc.from_blocks(image, format, c.image, &blocks))
                            .transpose()?;
                        Target::Encoded {
                            blocks,
                            strides,
                            decode,
                        }
                    }
                    None => {
                        let mut copy = prepared.copy;
                        if island_rects > 1 {
                            // A single original chunk bounds the sum of
                            // disjoint 32-bit texels; every size aligns the next.
                            copy.buffer_offset = packed_end;
                            packed_end += u64::from(c.size);
                        }
                        Target::Copy(copy)
                    }
                },
                size: c.size,
                masked,
                push: [
                    base,
                    g.row_bytes,
                    g.rows,
                    g.tile_h,
                    g.tile_d,
                    region.stride,
                    x,
                    y,
                    z,
                    c.row,
                    c.rows,
                    c.size,
                    0,
                    u32::from(reverse),
                    if masked { exact.len() as u32 } else { 0 },
                    u32::from(aligned),
                ],
            });
        }
        if trace {
            let (
                depth_overwrite_rects,
                depth_seed_bytes,
                retile_island_rects,
                retile_holes_avoided,
            ) = if reverse {
                (0, 0, island_rects, island_envelope - island_bytes)
            } else {
                (island_rects, island_envelope, 0, 0)
            };
            let raw_pool = buffer
                .guest_origin
                .get()
                .and_then(|owner| owner.pool_serial());
            platform::frame_trace::event(
                "nvn_tile_alias_window",
                format_args!(
                    "image={:x} image_lease_bytes={} raw_pool={raw_pool:?} raw_base={:#x} backing_offset={} backing_bytes={} format={} reverse={reverse} encoded={} chunks={} previous_bytes={previous_bytes} issued_bytes={issued_bytes} seed_bytes_avoided={seed_bytes_avoided} depth_overwrite_rects={depth_overwrite_rects} depth_seed_bytes={depth_seed_bytes} retile_island_rects={retile_island_rects} retile_holes_avoided={retile_holes_avoided} ranges={}",
                    image.identity(),
                    image.allocation_bytes(),
                    buffer.address,
                    raw.span.offset,
                    raw.size(),
                    info.format.as_raw(),
                    image.0.astc.is_some(),
                    chunks.len(),
                    exact.len(),
                ),
            );
        }
        let addresses = [
            buffer.address + aligned,
            workspace.scratch.address,
            masks.as_ref().map_or(0, |m| m.buffer.address + m.offset),
        ];
        if footprint == FootprintOwner::Recording {
            for r in exact {
                self.attach(
                    &raw.slice(r.start, r.end - r.start)?,
                    !reverse,
                    reverse,
                    reverse,
                )?;
            }
        }
        let mut transfer = Transfer {
            addresses,
            workspace,
            image: image.clone(),
            raw: Span {
                buffer: buffer.clone(),
                offset: aligned,
                len: end - aligned,
            },
            raw_runs: raw::word_runs(exact, raw.span.offset),
            copy_alignment: u64::from(b.bytes) * 4,
            packed_end,
            _mask: masks,
            chunks,
            reverse,
        };
        if footprint == FootprintOwner::OrderedAliasPlan
            && !reverse
            && !any_masked
            && image.0.astc.is_none()
            && transfer.chunks.len() == 1
        {
            transfer.packed_end = u64::from(transfer.chunks[0].size);
            if let Some(Op::TileTransfer(last)) = self.ops.last_mut()
                && let Some(last) = Arc::get_mut(last)
                && last.append_full(&mut transfer)
            {
                return Ok(());
            }
        }
        self.ops.push(Op::TileTransfer(Arc::new(transfer)));
        Ok(())
    }
}

fn intersects(a: &[Range<u64>], b: &[Range<u64>]) -> bool {
    a.iter().any(|r| {
        b[b.partition_point(|v| v.end <= r.start)..]
            .first()
            .is_some_and(|v| v.start < r.end)
    })
}
