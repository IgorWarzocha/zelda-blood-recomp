//! One bounded causal record per reached NV12 delivery, including fault prefixes.

use std::fmt;
use std::time::Instant;

use super::{Output, Plane, preview, store};
use crate::fault::BootFault;
use crate::graphics::native_backend::observe_cpu_write_admission;

const EVENT: &str = "video_nv12_delivery";

pub(super) struct Receipt<'a, 'pixels> {
    output: &'a Output,
    planes: &'a [Plane<'pixels>; 2],
    x: usize,
    y: usize,
    stage: &'static str,
    preview_stop: Option<usize>,
    preview: (usize, u64),
    preview_us: u128,
    guarded: Option<(usize, u64)>,
    admission_us: u128,
    stores: [Stores; 2],
}

#[derive(Default)]
struct Stores {
    groups: usize,
    bytes: usize,
    write_error: bool,
}

impl<'a, 'pixels> Receipt<'a, 'pixels> {
    pub(super) fn begin(
        output: &'a Output,
        planes: &'a [Plane<'pixels>; 2],
        x: usize,
        y: usize,
    ) -> Option<Self> {
        platform::frame_trace::event_enabled(EVENT).then(|| Self {
            output,
            planes,
            x,
            y,
            stage: "preview_error",
            preview_stop: None,
            preview: (0, 0),
            preview_us: 0,
            guarded: None,
            admission_us: 0,
            stores: Default::default(),
        })
    }

    pub(super) fn admit(&mut self, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
        let started = Instant::now();
        let ranges = preview(self.planes, |i| self.preview_stop = Some(i));
        self.preview_us = started.elapsed().as_micros();
        let ranges = ranges?;
        self.preview = summary(&ranges);
        self.stage = "admission_error";
        let started = Instant::now();
        let result = observe_cpu_write_admission(cpu, &ranges, |guarded| {
            self.guarded = Some(summary(guarded));
        });
        self.admission_us = started.elapsed().as_micros();
        result?;
        self.stage = "before_store";
        Ok(())
    }

    pub(super) fn copy_plane(&mut self, i: usize) -> Result<(usize, usize), BootFault> {
        self.stage = if i == 0 { "y_error" } else { "uv_error" };
        let stats = &mut self.stores[i];
        self.planes[i].copy(|address, bytes| {
            let result = store(address, bytes);
            if result.is_ok() {
                stats.groups += 1;
                stats.bytes += bytes.len();
            } else {
                // A failed kernel store can itself leave writes; count only
                // the groups whose original store actually returned success.
                stats.write_error = true;
            }
            result
        })
    }

    pub(super) fn complete(&mut self) {
        self.stage = "stores_complete";
    }
}

fn summary(ranges: &[(u64, u64)]) -> (usize, u64) {
    (ranges.len(), ranges.iter().map(|&(_, bytes)| bytes).sum())
}

fn plane_detail<'a>(
    prefix: &'a str,
    plane: &'a Plane<'_>,
    stores: &'a Stores,
) -> impl fmt::Display + 'a {
    fmt::from_fn(move |f| {
        let count = plane.row_bytes();
        let mode = if plane.destination == 0 || count == 0 || plane.rows == 0 {
            "empty"
        } else if plane.packed(count) {
            "packed"
        } else {
            "strided"
        };
        write!(
            f,
            "{prefix}_mode={mode} {prefix}_src_pitch={} {prefix}_pitch={} {prefix}_capacity={} {prefix}_row_bytes={count} {prefix}_requested_rows={} {prefix}_store_groups={} {prefix}_stored_rows={} {prefix}_stored_bytes={} {prefix}_write_error={}",
            plane.stride,
            plane.pitch,
            plane.size,
            plane.rows,
            stores.groups,
            stores.bytes.checked_div(count).unwrap_or(0),
            stores.bytes,
            stores.write_error,
        )
    })
}

impl Drop for Receipt<'_, '_> {
    fn drop(&mut self) {
        let slot = &self.output.slot;
        let (guard_ranges, guard_bytes) = self.guarded.unwrap_or_default();
        let preview_stop = match self.preview_stop {
            Some(0) => "y",
            Some(_) => "uv",
            None => "none",
        };
        platform::frame_trace::event(
            EVENT,
            format_args!(
                "decoder={} sequence={} pts_ns={} source={}x{} crop_x={} crop_y={} crop_width={} crop_height={} outcome={} preview_stop={preview_stop} preview_ranges={} preview_bytes={} preview_us={} guard_selected={} guard_ranges={guard_ranges} guard_bytes={guard_bytes} admission_us={} {} {}",
                self.output.decoder,
                slot.sequence,
                slot.pts_ns,
                slot.width,
                slot.height,
                self.x,
                self.y,
                self.planes[0].cols,
                self.planes[0].rows,
                self.stage,
                self.preview.0,
                self.preview.1,
                self.preview_us,
                self.guarded.is_some(),
                self.admission_us,
                plane_detail("y", &self.planes[0], &self.stores[0]),
                plane_detail("uv", &self.planes[1], &self.stores[1]),
            ),
        );
    }
}
