//! GPU-only transfers between a proven image region and its raw NVN alias.
pub(crate) mod capture;
mod detile_run;
mod islands;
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
mod repair;
pub(crate) mod seed;
mod window;
mod workspace;

pub use capture::{PackedSeed, PackedSeedReservation};
pub(crate) use detile_run::{DetileRun, Work as DetileWork};
pub use region::Region;
pub use repair::DepthRepair;
pub(crate) use workspace::{Cache, Workspace};

use crate::{
    Error, PhysicalSlice, Recorder, Surface, TextureRegion, allocation::Span, commands::Op,
    texture::block_geometry,
};
use ash::vk;
use region::merge;
use std::{ops::Range, sync::Arc};

/// Owned representation transfer for worker-offloaded ordered alias linking.
pub struct OwnedAliasTransfer {
    pub before: usize,
    pub image: Surface,
    pub raw: PhysicalSlice,
    pub region: Arc<Region>,
    pub mask: Vec<Range<u64>>,
    pub repair: Option<Box<DepthRepair>>,
    pub to_raw: bool,
    pub replica: Option<Box<crate::ImageReplica>>,
}

impl OwnedAliasTransfer {
    pub fn as_transfer(&self) -> crate::AliasTransfer<'_> {
        crate::AliasTransfer {
            before: self.before,
            image: &self.image,
            raw: &self.raw,
            region: &self.region,
            mask: match &self.repair {
                Some(plan) => plan.required(),
                None => &self.mask,
            },
            repair: self.repair.as_deref(),
            to_raw: self.to_raw,
            replica: self.replica.as_deref(),
        }
    }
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

/// Identifies the owner of the raw access footprint for this recording.
#[derive(PartialEq)]
pub struct AliasFootprint {
    ordered: bool,
}

impl AliasFootprint {
    /// Attach the selected physical reads or writes to this recorder.
    pub const RECORDING: Self = Self { ordered: false };

    // Only the ordered linker can lend the original plan's footprint.
    pub(crate) const ORDERED_ALIAS_PLAN: Self = Self { ordered: true };
}

impl Transfer {
    pub(crate) fn route_ids(&self) -> &[u64] {
        &self.route_ids
    }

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

    pub(crate) fn dense_bytes(&self) -> u64 {
        self.chunks.iter().map(|c| u64::from(c.size)).sum()
    }

    pub(crate) fn timing_label(&self) -> String {
        let dir = if self.reverse { "from_img" } else { "to_img" };
        let mode = if self.image.0.astc.is_some() {
            "astc"
        } else if self.chunks.iter().any(|c| c.masked) {
            "tile_masked"
        } else {
            "tile"
        };
        format!("{dir}:{}B:{mode}", self.dense_bytes())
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
    /// Record the transfer admitted at the original byte-authority cut.
    pub fn insert_alias(
        &mut self,
        t: &crate::AliasTransfer<'_>,
        footprint: AliasFootprint,
    ) -> Result<(), Error> {
        if let Some(replica) = t.replica {
            self.ops.push(replica.operation(self.ctx)?);
            return Ok(());
        }
        if footprint == AliasFootprint::ORDERED_ALIAS_PLAN && !t.raw.is_pool_slice() {
            return Err(Error::Invalid("alias transfer needs a retained pool slice"));
        }
        let (image, raw, region) = (t.image, t.raw, t.region);
        let reverse = t.to_raw;
        if !Arc::ptr_eq(self.ctx, &image.0.ctx) || !Arc::ptr_eq(self.ctx, &raw.span.buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        let intersection;
        let exact = if let Some(repair) = t.repair {
            if reverse || !repair.matches(region, raw, image, t.mask) {
                return Err(Error::Invalid("D32 alias repair operands changed"));
            }
            repair.exact()
        } else if t.mask == region.ranges() {
            region.ranges()
        } else {
            if !repair::valid_ranges(t.mask) {
                return Err(Error::Invalid(
                    "GPU alias authority ranges must be sorted and disjoint",
                ));
            }
            // Intersect against actual texel runs, never the enclosing storage box.
            intersection = merge(region::intersection(region.ranges(), t.mask));
            &intersection
        };
        if exact.is_empty() {
            return Ok(());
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
            if footprint == AliasFootprint::RECORDING {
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
        let ordinary;
        let windows = if let Some(repair) = t.repair {
            &repair.plan
        } else {
            let can_split = if reverse {
                base.is_multiple_of(4) && image.0.astc.is_none()
            } else {
                info.format == vk::Format::D32_SFLOAT
            };
            ordinary = window::Windows::select(
                region,
                exact,
                masked,
                can_split,
                !reverse && base.is_multiple_of(4),
            );
            &ordinary
        };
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
            Some(self.uploads.capture(self.ctx, &bytes)?)
        } else {
            None
        };
        let workspace = self.tiling.get(self.ctx)?;
        let mut chunks = Vec::with_capacity(windows.rects.len());
        let mut packed_end = 0;
        for (c, masked) in &windows.rects {
            let masked = *masked;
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
                        if windows.islands() > 1 {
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
        let addresses = [
            buffer.address + aligned,
            workspace.scratch.address,
            masks.as_ref().map_or(0, |m| m.buffer.address + m.offset),
        ];
        if footprint == AliasFootprint::RECORDING {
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
            route_ids: Box::default(),
            copy_alignment: u64::from(b.bytes) * 4,
            packed_end,
            _mask: masks,
            chunks,
            reverse,
        };
        if footprint == AliasFootprint::ORDERED_ALIAS_PLAN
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
