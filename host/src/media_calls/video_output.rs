//! A retained decoded picture, independent of decoder registry ownership.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::video::{fault, store};
use super::video_audit::{self, Phase};
use super::video_progress::{Pictures, Region};
use crate::fault::BootFault;

mod receipt;
use receipt::Receipt;

pub(super) struct Output {
    pub decoder: u64,
    pub movie_source: u64,
    pub index: usize,
    pub slot: audio::codec::Slot,
    pub pictures: Arc<Mutex<Pictures>>,
    pub audit: Option<video_audit::Shared>,
}

impl Output {
    pub(super) fn copy(&self, a: &[u64], cpu: &mut cpu::Cpu) -> Result<u64, BootFault> {
        let Self {
            decoder,
            movie_source,
            index,
            slot,
            pictures,
            audit,
        } = self;
        let decoder = *decoder;
        let width = slot.width as usize;
        let height = slot.height as usize;
        let x = (a[2] as u16 as usize).min(width);
        let y = (a[3] as u16 as usize).min(height);
        let cols = (a[4] as u16 as usize).min(width - x);
        let rows = (a[5] as u16 as usize).min(height - y);
        let chroma_stride = 2 * width.div_ceil(2);
        let planes = [
            Plane {
                source: &slot.nv12,
                offset: y * width + x,
                stride: width,
                cols,
                rows,
                destination: a[6],
                pitch: a[7],
                size: a[8],
            },
            Plane {
                source: &slot.nv12,
                offset: width * height + (y / 2) * chroma_stride + 2 * (x / 2),
                stride: chroma_stride,
                cols: 2 * cols.div_ceil(2),
                rows: rows.div_ceil(2),
                destination: a[9],
                pitch: a[10],
                size: a[11],
            },
        ];
        let mut receipt = Receipt::begin(self, &planes, x, y);
        if let Some(receipt) = &mut receipt {
            receipt.admit(cpu)?;
        } else {
            let ranges = preview(&planes, |_| {})?;
            crate::graphics::admit_cpu_write_ranges(cpu, &ranges)?;
        }
        // Serialise deliveries only after physical visibility waits. The
        // original stores still check guards and never replay a partial copy.
        let mut pictures = pictures
            .lock()
            .map_err(|_| fault("video picture progress lock poisoned"))?;
        let sample = video_audit::begin(audit, Phase::CopyNv12, decoder)?;
        let timing = sample.map(|_| Instant::now());
        let mut luma = (0usize, 0usize);
        let mut chroma = (0usize, 0usize);
        let copied = (|| {
            let _trace = platform::frame_trace::Span::begin(
                "video_plane_copy",
                format_args!(
                    "decoder={decoder} sequence={} pts_ns={} width={cols} height={rows}",
                    slot.sequence, slot.pts_ns
                ),
            );
            if let Some(receipt) = &mut receipt {
                luma = receipt.copy_plane(0)?;
                chroma = receipt.copy_plane(1)?;
                receipt.complete();
            } else {
                luma = planes[0].copy(store)?;
                chroma = planes[1].copy(store)?;
            }
            Ok(())
        })();
        // Stop before private-file IO, progress classification or audit waits.
        let elapsed = timing.map(|started| started.elapsed());
        drop(receipt);
        if let (Some(audit), Some(sample), Some(elapsed)) = (audit, sample, elapsed) {
            video_audit::lock(audit)?.copied(sample, elapsed, decoder, *index, slot, a, &copied)?;
        }
        copied?;
        let delivered_cols = luma.0.min((chroma.0 / 2 * 2).saturating_sub(x % 2));
        let delivered_rows = luma.1.min((chroma.1 * 2).saturating_sub(y % 2));
        let mut nonblank = false;
        if delivered_cols > 0 && delivered_rows > 0 {
            let sequence = slot.sequence;
            let pts = slot.pts_ns;
            // Match the phase-1 GPU probe. Describe actual row writes, not
            // caller capacities or a contiguous range that includes padding.
            if super::video_trace::active() {
                super::video_trace::remember(a, luma, chroma);
                platform::frame_trace::event(
                    "video_delivered",
                    format_args!(
                        "decoder={decoder} sequence={sequence} pts_ns={pts} width={delivered_cols} height={delivered_rows} phase=1 movie_source={movie_source} pool={:#x} slot={index} crop_x={x} crop_y={y} y_addr={:#x} y_pitch={} y_row_bytes={} y_rows={} uv_addr={:#x} uv_pitch={} uv_row_bytes={} uv_rows={}",
                        slot.pool, a[6], a[7], luma.0, luma.1, a[9], a[10], chroma.0, chroma.1,
                    ),
                );
            } else {
                platform::frame_trace::event(
                    "video_delivered",
                    format_args!(
                        "decoder={decoder} sequence={sequence} pts_ns={pts} width={delivered_cols} height={delivered_rows}"
                    ),
                );
            }
            player::movie_picture(*movie_source, u64::from(slot.sequence), slot.pts_ns);
            if let Some(audit) = audit {
                let capture_pending = video_audit::lock(audit)?.wants_frame();
                nonblank = pictures.delivered(
                    decoder,
                    slot,
                    Region {
                        x,
                        y,
                        cols: delivered_cols,
                        rows: delivered_rows,
                    },
                    [a[6], a[9]],
                    capture_pending,
                )?;
            }
        }
        if let Some(audit) = audit {
            video_audit::lock(audit)?.observe(decoder, slot, a, nonblank)?;
        }
        Ok(0)
    }
}

struct Plane<'a> {
    source: &'a [u8],
    offset: usize,
    stride: usize,
    cols: usize,
    rows: usize,
    destination: u64,
    pitch: u64,
    size: u64,
}

// Describe the reached stores using the same clipping and source validation as
// copying. A failed preview stops there; only the real copy reports that error
// after its original prefix of stores. Never publish padding or unused capacity.
fn preview(
    planes: &[Plane<'_>],
    mut stopped: impl FnMut(usize),
) -> Result<Vec<(u64, u64)>, BootFault> {
    let mut ranges = Vec::with_capacity(2);
    crate::active::with_space(|space| {
        for (i, plane) in planes.iter().enumerate() {
            let reached = plane.copy(|address, bytes| {
                let bytes = bytes.len() as u64;
                if !space.writable(memory::GuestAddr::new(address), bytes) {
                    return Err(fault("codec plane destination is not writable"));
                }
                ranges.push((address, bytes));
                Ok(())
            });
            if reached.is_err() {
                stopped(i);
                break;
            }
        }
        Ok(())
    })
    .map_err(|detail| BootFault::Memory { detail })?;
    Ok(ranges)
}

impl Plane<'_> {
    fn row_bytes(&self) -> usize {
        (self.cols as u64).min(self.pitch) as usize
    }

    fn packed(&self, count: usize) -> bool {
        self.stride == count && self.pitch == count as u64
    }

    fn copy(
        &self,
        mut write: impl FnMut(u64, &[u8]) -> Result<(), BootFault>,
    ) -> Result<(usize, usize), BootFault> {
        let Self {
            source,
            offset,
            stride,
            cols: _,
            rows,
            destination,
            pitch,
            size,
        } = *self;
        if destination == 0 {
            return Ok((0, 0));
        }
        let count = self.row_bytes();
        if rows == 0 || count == 0 {
            return Ok((0, 0));
        }
        if self.packed(count) {
            // Whole packed rows are one actual guest write, not thousands of
            // address-space lock/store calls. Do not include padding or a partial
            // row beyond the supplied plane size; strided crops keep the row path.
            let complete_rows = (rows as u64).min(size / count as u64) as usize;
            if complete_rows == 0 {
                return Ok((0, 0));
            }
            let length = complete_rows
                .checked_mul(count)
                .ok_or_else(|| fault("codec plane copy size wraps"))?;
            let end = offset
                .checked_add(length)
                .ok_or_else(|| fault("codec plane source range wraps"))?;
            let bytes = source
                .get(offset..end)
                .ok_or_else(|| fault("codec: decoded NV12 plane is truncated"))?;
            write(destination, bytes)?;
            return Ok((count, complete_rows));
        }
        let mut copied_rows = 0;
        for row in 0..rows {
            let at = (row as u64)
                .checked_mul(pitch)
                .ok_or_else(|| fault("codec plane offset wraps"))?;
            if at.checked_add(count as u64).is_none_or(|end| end > size) {
                break;
            }
            let address = destination
                .checked_add(at)
                .ok_or_else(|| fault("codec plane address wraps"))?;
            let src = offset + row * stride;
            let bytes = source
                .get(src..src + count)
                .ok_or_else(|| fault("codec: decoded NV12 plane is truncated"))?;
            write(address, bytes)?;
            copied_rows += 1;
        }
        Ok((count, copied_rows))
    }
}
