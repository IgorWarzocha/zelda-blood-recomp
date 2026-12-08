//! GPU-only transfers between a proven image region and its raw NVN alias.
pub(crate) mod capture;
mod detile_run;
mod linear;
mod packed;
mod raw {
    //! Physical raw buffer effects; the guest byte-authority mask is separate.
    use super::{Transfer, region::merge};
    use crate::allocation::Span;
    use std::ops::Range;

    impl Transfer {
        pub(super) fn hazard_ranges(&self) -> impl Iterator<Item = Range<u64>> + '_ {
            self.raw_runs
                .is_empty()
                .then(|| self.raw.offset..self.raw.offset + self.raw.len)
                .into_iter()
                .chain(self.raw_runs.iter().cloned())
        }

        pub(crate) fn visit_raw(&self, mut visit: impl FnMut(&Span)) {
            if self.raw_runs.is_empty() {
                visit(&self.raw);
            } else {
                let mut span = self.raw.clone();
                for range in &self.raw_runs {
                    span.offset = range.start;
                    span.len = range.end - range.start;
                    visit(&span);
                }
            }
        }

        pub(super) fn append_raw_hazards(&mut self, next: &Self) {
            let ranges = self.hazard_ranges().chain(next.hazard_ranges()).collect();
            let ranges = merge(ranges);
            let end = (self.raw.offset + self.raw.len).max(next.raw.offset + next.raw.len);
            self.raw.offset = self.raw.offset.min(next.raw.offset);
            self.raw.len = end - self.raw.offset;
            self.raw_runs = if (2..=MAX_RAW_HAZARDS).contains(&ranges.len()) {
                ranges
            } else {
                Vec::new()
            };
        }
    }

    // Alias shader reads and reverse atomics touch containing 32-bit words. Keep
    // word-aligned holes out of the dependency ledger unless a very fragmented
    // mask would explode the native barrier plan. Byte ownership is still exact.
    const MAX_RAW_HAZARDS: usize = 128;

    pub(super) fn word_runs(exact: &[Range<u64>], base: u64) -> Vec<Range<u64>> {
        let mut rows: Vec<Range<u64>> = Vec::new();
        for range in exact {
            let start = (base + range.start) & !3;
            let end = (base + range.end).next_multiple_of(4);
            if let Some(last) = rows.last_mut()
                && start <= last.end
            {
                last.end = last.end.max(end);
                continue;
            }
            if rows.len() == MAX_RAW_HAZARDS {
                return Vec::new();
            }
            rows.push(start..end);
        }
        if rows.len() == 1 { Vec::new() } else { rows }
    }
}
mod record;
mod region;
pub(crate) mod seed;
mod window;
mod workspace;

pub use capture::{PackedSeed, PackedSeedReservation};
pub use region::Region;
pub(crate) use workspace::{Cache, Workspace};

use crate::{
    Error, Surface, TextureRegion,
    allocation::Span,
    context::Context,
    texture::block_geometry,
};
use ash::vk;
use region::merge;
use std::{ops::Range, sync::Arc};

fn valid_ranges(ranges: &[Range<u64>]) -> bool {
    ranges.iter().all(|r| r.start < r.end) && ranges.windows(2).all(|w| w[0].end < w[1].start)
}

pub(crate) enum AliasOp {
    Replica(crate::texture_copy::ImageCopy),
    Linear(crate::region::TransferRegions),
    Tiled(Transfer),
}

pub(crate) struct Transfer {
    addresses: [u64; 3],
    workspace: Arc<Workspace>,
    image: Surface,
    raw: Span,
    raw_runs: Vec<Range<u64>>,
    route_ids: Box<[u64]>,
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

impl Transfer {
    pub fn image(&self) -> &Surface {
        &self.image
    }

    pub fn regions(&self) -> impl Iterator<Item = (TextureRegion, bool)> + '_ {
        self.chunks
            .iter()
            .map(|c| (c.region, !self.reverse && !c.masked))
    }

    pub fn to_image(&self) -> bool {
        !self.reverse
    }

    pub(crate) fn raw_spans(&self) -> impl Iterator<Item = Span> + '_ {
        let base = self.raw.clone();
        self.hazard_ranges().map(move |r| Span {
            buffer: base.buffer.clone(),
            offset: r.start,
            len: r.end - r.start,
        })
    }

    pub(crate) fn prepare(
        ctx: &Arc<Context>,
        uploads: &crate::upload_arena::Uploads,
        tiling: &Cache,
        astc: &crate::astc::Decoder,
        t: &crate::AliasTransfer<'_>,
    ) -> Result<Option<(AliasOp, Vec<Span>)>, Error> {
        if let Some(replica) = t.replica {
            if !Arc::ptr_eq(ctx, &replica.copy().src.0.ctx) {
                return Err(Error::WrongDevice);
            }
            return Ok(Some((AliasOp::Replica(replica.copy().clone()), Vec::new())));
        }
        let (image, raw, region) = (t.image, t.raw, t.region);
        let reverse = t.to_raw;
        if !Arc::ptr_eq(ctx, &image.0.ctx) || !Arc::ptr_eq(ctx, &raw.span.buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        let intersection;
        let exact = if t.mask == region.ranges() {
            region.ranges()
        } else {
            if !valid_ranges(t.mask) {
                return Err(Error::Invalid(
                    "GPU alias authority ranges must be sorted and disjoint",
                ));
            }
            intersection = merge(region::intersection(region.ranges(), t.mask));
            &intersection
        };
        if exact.is_empty() {
            return Ok(None);
        }
        if reverse && !raw.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        let masked = !std::ptr::eq(exact, region.ranges()) && exact != region.ranges();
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
            return Err(Error::Invalid(
                "GPU alias tiling cannot reinterpret this image representation",
            ));
        }
        let last = exact.last().unwrap().end;
        if last > raw.size() {
            return Err(Error::Invalid("GPU alias exceeds retained physical slice"));
        }
        let mut raw_slices = Vec::with_capacity(exact.len());
        for r in exact {
            raw_slices.push(raw.slice(r.start, r.end - r.start)?.span);
        }
        if let Some(copy) = linear::qualify(image, raw, region, exact, reverse) {
            return Ok(Some((AliasOp::Linear(copy), raw_slices)));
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
        let windows = window::Windows::new(region, exact, masked);
        let any_masked = windows.masked();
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
            Some(uploads.capture(ctx, &bytes)?)
        } else {
            None
        };
        let workspace = tiling.get(ctx)?;
        let mut chunks = Vec::with_capacity(windows.rects.len());
        let packed_end = 0;
        for (c, masked) in &windows.rects {
            let masked = *masked;
            let prepared = c.image.prepare(image)?;
            debug_assert_eq!(prepared.size, u64::from(c.size));
            let [x, y, z] = c.origin;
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
                            .then(|| astc.from_blocks(image, format, c.image, &blocks))
                            .transpose()?;
                        Target::Encoded {
                            blocks,
                            strides,
                            decode,
                        }
                    }
                    None => Target::Copy(prepared.copy),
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
        let addresses = [
            buffer.address + aligned,
            workspace.scratch.address,
            masks.as_ref().map_or(0, |m| m.buffer.address + m.offset),
        ];
        let transfer = Transfer {
            addresses,
            workspace,
            image: image.clone(),
            raw: Span {
                buffer: buffer.clone(),
                offset: aligned,
                len: end - aligned,
            },
            raw_runs: raw::word_runs(exact, raw.span.offset),
            route_ids: Box::default(),
            copy_alignment: u64::from(b.bytes) * 4,
            packed_end,
            _mask: masks,
            chunks,
            reverse,
        };
        Ok(Some((AliasOp::Tiled(transfer), raw_slices)))
    }
}

fn intersects(a: &[Range<u64>], b: &[Range<u64>]) -> bool {
    a.iter().any(|r| {
        b[b.partition_point(|v| v.end <= r.start)..]
            .first()
            .is_some_and(|v| v.start < r.end)
    })
}
