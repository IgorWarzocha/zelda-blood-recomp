//! Join a wide chained leaf nomination to its later accepted input range.
//! The observation adds no table capture, range check or byte authority.
use super::*;
use std::sync::Mutex;

const EVENT: &str = "nvn_pointer_wide_leaf";
pub(super) const MIN_BYTES: u64 = 64 << 20;
const MAX_ROWS: usize = 128;

#[derive(PartialEq)]
struct Leaf {
    source: [u8; 32],
    bank: u8,
    row: u32,
    stride: u32,
    hops: [i32; n::MAX_POINTER_DEPTH],
    depth: usize,
    addresses: (u64, u64, u64, u64),
    window: (u64, u64, u32),
    extent: Extent,
    opaque: bool,
}

static SEEN: Mutex<(Vec<Leaf>, bool)> = Mutex::new((Vec::new(), false));

pub(super) fn active() -> bool {
    nvn::input_authority_diagnostics() && platform::frame_trace::event_enabled(EVENT)
}

pub(super) fn nominate(
    source: [u8; 32],
    launch: Launch,
    (bank, row, stride, hops): (u8, u32, u32, &[i32]),
    addresses: (u64, u64, u64, u64),
    window: (u64, u64, u32),
    extent: Extent,
    opaque: bool,
) {
    let mut path = [0; n::MAX_POINTER_DEPTH];
    path[..hops.len()].copy_from_slice(hops);
    let leaf = Leaf {
        source,
        bank,
        row,
        stride,
        hops: path,
        depth: hops.len(),
        addresses,
        window,
        extent,
        opaque,
    };
    let Ok(mut seen) = SEEN.lock() else { return };
    if seen.1 || seen.0.contains(&leaf) {
        return;
    }
    if seen.0.len() == MAX_ROWS {
        seen.1 = true;
        drop(seen);
        platform::frame_trace::event(EVENT, format_args!("truncated=true limit={MAX_ROWS}"));
        return;
    }
    seen.0.push(leaf);
    drop(seen);
    let (first, leaf, base, bytes) = addresses;
    let (address, size, access) = window;
    let source = super::super::super::startup::hex(source);
    platform::frame_trace::event(
        EVENT,
        format_args!(
            "source={source} bank={bank} row={row:#x} stride={stride:#x} hops={hops:?} first={first:#x} leaf={leaf:#x} buffer={base:#x} buffer_bytes={bytes} address={address:#x} bytes={size} access={access} extent={extent:?} retained={opaque} launch={launch:?}"
        ),
    );
}
