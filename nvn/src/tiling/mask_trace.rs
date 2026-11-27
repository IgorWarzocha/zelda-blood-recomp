//! In the narrow texture capture, lend exact geometry and authority intervals
//! for offline qualification of larger depth imports. Never collect texels.
use super::{Region, window::Window};
use crate::{PhysicalSlice, Surface};
use platform::frame_trace;
use std::{
    collections::HashSet,
    ops::Range,
    sync::{LazyLock, Mutex},
};

const EVENT: &str = "texture_depth_mask";
const IMAGES: usize = 32;
const INTERVALS: usize = 4096;
const PART: usize = 32;

pub(super) fn depth(
    image: &Surface,
    raw: &PhysicalSlice,
    region: &Region,
    window: &Window,
    exact: &[Range<u64>],
) {
    if window.size < 1 << 20
        || region.chunks.len() != 1
        || exact.len() > INTERVALS
        || !frame_trace::event_enabled(EVENT)
    {
        return;
    }
    static SEEN: LazyLock<Mutex<HashSet<usize>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
    let identity = image.identity();
    let sample = {
        let Ok(mut images) = SEEN.lock() else { return };
        if images.len() >= IMAGES || !images.insert(identity) {
            return;
        }
        images.len()
    };
    let g = region.geometry;
    let raw_pool = raw
        .span
        .buffer
        .guest_origin
        .get()
        .and_then(|o| o.pool_serial());
    let parts = exact.len().div_ceil(PART);
    frame_trace::event(
        EVENT,
        format_args!(
            "sample={sample} image={identity:x} raw_pool={raw_pool:?} raw_base={:#x} backing_offset={} base={} full_row={} full_rows={} full_slices={} tile_h={} tile_d={} stride={} image_offset={:?} image_extent={:?} mip={} layer={} origin={:?} row={} rows={} dense_bytes={} ranges={} parts={parts}",
            raw.span.buffer.address,
            raw.span.offset,
            g.base,
            g.row_bytes,
            g.rows,
            g.slices,
            g.tile_h,
            g.tile_d,
            region.stride,
            window.image.offset,
            window.image.extent,
            window.image.level,
            window.image.layer,
            window.origin,
            window.row,
            window.rows,
            window.size,
            exact.len(),
        ),
    );
    for (part, intervals) in exact.chunks(PART).enumerate() {
        frame_trace::event(
            EVENT,
            format_args!("sample={sample} part={part} intervals={intervals:?}"),
        );
    }
}
