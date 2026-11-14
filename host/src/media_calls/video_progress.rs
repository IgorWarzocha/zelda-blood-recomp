//! Content and media time of pictures actually copied into guest NV12 planes.
mod content;
use super::video::fault;
use crate::fault::BootFault;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Pictures(HashMap<u64, Progress>);

struct Progress {
    first_pts: i64,
    last_report: Option<Instant>,
    reported_media_ns: i64,
    reports: u8,
    nonblank: bool,
}

pub(super) struct Region {
    pub x: usize,
    pub y: usize,
    pub cols: usize,
    pub rows: usize,
}

impl Pictures {
    pub(super) fn reset(&mut self, source: u64) {
        self.0.remove(&source);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn delivered(
        &mut self,
        source: u64,
        slot: &audio::codec::Slot,
        region: Region,
        destinations: [u64; 2],
        capture_pending: bool,
    ) -> Result<bool, BootFault> {
        let progress = self.0.entry(source).or_insert(Progress {
            first_pts: slot.pts_ns,
            last_report: None,
            reported_media_ns: 0,
            reports: 0,
            nonblank: false,
        });
        let elapsed = slot.pts_ns.saturating_sub(progress.first_pts).max(0);
        if progress.reports < 64
            && progress.last_report.is_none_or(|last| {
                last.elapsed() >= Duration::from_secs(1)
                    && elapsed.saturating_sub(progress.reported_media_ns) >= 250_000_000
            })
        {
            progress.reports += 1;
            progress.last_report = Some(Instant::now());
            // Sixty-four reports cover at least 15.75 seconds of media even
            // when delivery is slow. A wall-only cap truncated the fade clock.
            progress.reported_media_ns = elapsed;
            eprintln!(
                "video: picture progress source={source:#x} sequence={} pts_ns={} first_pts_ns={} elapsed_ns={elapsed} sample={} limit=64 min_media_step_ns=250000000; actual guest NV12 copy, not rendered pixels",
                slot.sequence, slot.pts_ns, progress.first_pts, progress.reports,
            );
        }
        if progress.nonblank && !capture_pending {
            return Ok(false);
        }
        let width = usize::from(slot.width);
        let height = usize::from(slot.height);
        let chroma_stride = 2 * width.div_ceil(2);
        let y_len = width * height;
        let expected = y_len + chroma_stride * height.div_ceil(2);
        if region.cols == 0
            || region.rows == 0
            || region
                .x
                .checked_add(region.cols)
                .is_none_or(|end| end > width)
            || region
                .y
                .checked_add(region.rows)
                .is_none_or(|end| end > height)
            || slot.nv12.len() != expected
        {
            return Err(fault(format!(
                "delivered NV12 geometry source={source:#x} sequence={} size={width}x{height} rect={},{},{},{} bytes={} expected={expected}",
                slot.sequence,
                region.x,
                region.y,
                region.cols,
                region.rows,
                slot.nv12.len(),
            )));
        }
        let content::Content {
            visible,
            peak,
            y_min,
            y_max,
        } = content::classify(&slot.nv12, width, height, &region);
        let pixels = region.cols * region.rows;
        let nonblank = visible as u128 * 2000 > pixels as u128;
        if nonblank && !progress.nonblank {
            eprintln!(
                "video: nonblank picture delivered source={source:#x} sequence={} pts_ns={} elapsed_ns={elapsed} rect={},{},{},{} pixels={pixels} rgb_over_3={visible} max_rgb={peak} y_min={y_min} y_max={y_max} destination_y={:#x} destination_uv={:#x} criterion=limited-bt709-maxRGB>3-fraction>0.0005; actual guest NV12 copy, not rendered pixels",
                slot.sequence,
                slot.pts_ns,
                region.x,
                region.y,
                region.cols,
                region.rows,
                destinations[0],
                destinations[1],
            );
            progress.nonblank = true;
        }
        Ok(nonblank)
    }
}
