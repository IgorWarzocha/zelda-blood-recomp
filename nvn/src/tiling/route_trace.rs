//! Logical transfer selection. Later batch receipts own acceptance and retirement.
use super::{DepthRepair, Region, Transfer, mask_trace, window::Windows};
use crate::{PhysicalSlice, Surface};
use ash::vk;
use platform::frame_trace;
use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

const EVENT: &str = "nvn_tile_alias_window";

fn bytes(ranges: &[Range<u64>]) -> u64 {
    ranges.iter().map(|r| r.end - r.start).sum()
}

pub(super) fn linear(
    image: &Surface,
    raw: &PhysicalSlice,
    exact: &[Range<u64>],
    reverse: bool,
    rectangles: usize,
) {
    if !frame_trace::event_enabled(EVENT) {
        return;
    }
    let payload = bytes(exact);
    let (copy_in, copy_out) = if reverse { (payload, 0) } else { (0, payload) };
    let raw_pool = raw
        .span
        .buffer
        .guest_origin
        .get()
        .and_then(|o| o.pool_serial());
    frame_trace::event(
        EVENT,
        format_args!(
            "stage=native_plan route=direct_linear image={:x} image_lease_bytes={} raw_pool={raw_pool:?} raw_base={:#x} backing_offset={} backing_bytes={} format={} reverse={reverse} encoded=false chunks={rectangles} ranges={} required_bytes={payload} selected_bytes={payload} image_copy_in_bytes={copy_in} image_copy_out_bytes={copy_out} old_image_seed_bytes=0 tile_dispatches=0 full_preservation_windows=0",
            image.identity(),
            image.allocation_bytes(),
            raw.span.buffer.address,
            raw.span.offset,
            raw.size(),
            image.0.info.format.as_raw(),
            exact.len()
        ),
    );
}

pub(super) fn transfer(
    t: &mut Transfer,
    raw: &PhysicalSlice,
    region: &Region,
    exact: &[Range<u64>],
    windows: &Windows,
    repair: Option<&DepthRepair>,
) {
    let image = &t.image;
    if !t.reverse
        && image.0.info.format == vk::Format::D32_SFLOAT
        && frame_trace::event_enabled("texture_depth_mask")
    {
        for (window, masked) in &windows.rects {
            if *masked {
                mask_trace::depth(image, raw, region, window, exact);
            }
        }
    }
    // A cached recording can be submitted after capture activates. Give the
    // original occurrence its ID while armed, even if its plan row is absent.
    let route_id = if image.0.info.format == vk::Format::D32_SFLOAT && frame_trace::configured() {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        t.route_ids = Box::new([id]);
        id
    } else {
        0
    };
    if !frame_trace::event_enabled(EVENT) {
        return;
    }
    let encoded = image.0.astc.is_some();
    let issued_bytes: u64 = t.chunks.iter().map(|c| u64::from(c.size)).sum();
    let dispatches: u64 = t
        .chunks
        .iter()
        .map(|c| u64::from(t.workspace.dispatch_count(c.size)))
        .sum();
    let (copy_in, copy_out, seed) = if encoded {
        // ASTC edits an encoded plane directly. Decoder copies/dispatches have a separate owner.
        (0, 0, 0)
    } else if t.reverse {
        (issued_bytes, 0, 0)
    } else {
        let seed = t
            .chunks
            .iter()
            .filter(|c| c.masked)
            .map(|c| u64::from(c.size))
            .sum();
        (seed, issued_bytes, seed)
    };
    let islands = windows.islands();
    let envelope = u64::from(windows.island_envelope);
    let route = if encoded {
        "encoded_plane"
    } else if islands != 0 {
        "islands"
    } else if windows.masked() {
        "masked"
    } else {
        "complete_window"
    };
    let (depth_rects, depth_envelope, retile_rects, holes) = if t.reverse {
        (0, 0, islands, envelope.saturating_sub(issued_bytes))
    } else {
        (islands, envelope, 0, 0)
    };
    let avoided = if islands != 0 {
        depth_envelope
    } else if !encoded && !t.reverse {
        issued_bytes - seed
    } else {
        0
    };
    let full_preservation = if !encoded && !t.reverse {
        windows.full_fallbacks
    } else {
        0
    };
    let sparse_decline = repair.map_or(windows.decline, |r| r.sparse_decline);
    let alternative = repair.map_or("not_offered", |r| r.alternative);
    let raw_pool = raw
        .span
        .buffer
        .guest_origin
        .get()
        .and_then(|o| o.pool_serial());
    let required = repair.map_or(exact, DepthRepair::required);
    let previous_bytes = region.dispatch_shape(exact).0;
    frame_trace::event(
        EVENT,
        format_args!(
            "stage=native_plan route_id={route_id} route={route} image={:x} image_lease_bytes={} raw_pool={raw_pool:?} raw_base={:#x} backing_offset={} backing_bytes={} format={} reverse={} encoded={encoded} chunks={} previous_bytes={previous_bytes} issued_bytes={issued_bytes} seed_bytes_avoided={avoided} depth_overwrite_rects={depth_rects} depth_seed_bytes={depth_envelope} retile_island_rects={retile_rects} retile_holes_avoided={holes} ranges={} required_bytes={} selected_bytes={} sparse_decline={sparse_decline} alternative={alternative} full_preservation_windows={} image_copy_in_bytes={copy_in} image_copy_out_bytes={copy_out} old_image_seed_bytes={seed} tile_dispatches={dispatches}",
            image.identity(),
            image.allocation_bytes(),
            raw.span.buffer.address,
            raw.span.offset,
            raw.size(),
            image.0.info.format.as_raw(),
            t.reverse,
            t.chunks.len(),
            exact.len(),
            bytes(required),
            bytes(exact),
            full_preservation,
        ),
    );
}
