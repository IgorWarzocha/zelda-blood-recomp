//! Portable Maxwell geometry-shader metadata at control `+0x800`.

use super::bytes::{is_nvn2, magic_at, u32_at};
use crate::types::CONTROL_BYTES;

pub(crate) const GEOMETRY_OFFSET: usize = 0x800;

/// `1` canonical metadata, `0` absent, `-1` malformed. A failure clears `skip`.
pub(crate) fn geometry_control_get(
    control: &[u8],
    code: &[u8],
    mut skip: Option<&mut [u32; 8]>,
) -> i32 {
    if let Some(words) = skip.as_mut() {
        words.fill(0);
    }
    if control.len() < CONTROL_BYTES {
        return -1;
    }
    if is_nvn2(control) {
        return -1;
    }
    if !magic_at(control, GEOMETRY_OFFSET, b"TKGSMETA") {
        return 0;
    }
    let meta = &control[GEOMETRY_OFFSET..GEOMETRY_OFFSET + 0x40];
    let kind = u32_at(meta, 16);
    if u32_at(meta, 8) != 1
        || u32_at(meta, 12) != 0x40
        || (kind != 1 && kind != 3)
        || u32_at(meta, 20) != 1
        || !geometry_context(control, code)
        || meta[56..64].iter().any(|b| *b != 0)
    {
        return -1;
    }
    let mut words = [0u32; 8];
    for (i, word) in words.iter_mut().enumerate() {
        *word = u32_at(meta, 24 + i * 4);
    }
    if !geometry_mask_ok(&words) {
        return -1;
    }
    if let Some(dest) = skip {
        *dest = words;
    }
    1
}

pub(crate) fn geometry_lowered(control: &[u8]) -> bool {
    u32_at(control, GEOMETRY_OFFSET + 16) == 3
}

pub(crate) fn geometry_mask_ok(skip: &[u32; 8]) -> bool {
    if skip[0] != 0x0fff_ffff {
        return false;
    }
    for word in &skip[1..=4] {
        for bit in (0..32).step_by(4) {
            let nibble = (word >> bit) & 15;
            if nibble != 0 && nibble != 15 {
                return false;
            }
        }
    }
    skip[5] == u32::MAX && skip[6] == u32::MAX && skip[7] == u32::MAX
}

fn geometry_context(control: &[u8], code: &[u8]) -> bool {
    if control.len() < CONTROL_BYTES || is_nvn2(control) {
        return false;
    }
    let length = u32_at(control, 0x704);
    let c1 = u32_at(control, 0x700);
    if u32_at(control, 0x714) != 2
        || length as usize > code.len()
        || c1 > length
        || c1 < 0x90
        || (c1 - 0x30) % 8 != 0
        || (length - 0x30) % 8 != 0
        || magic_at(control, 0x860, b"DKC0")
        || magic_at(control, 0x860, b"DKC1")
    {
        return false;
    }
    if code.len() < 0x44 {
        return false;
    }
    let w0 = u32_at(code, 0x30);
    (w0 & 31) == 1
        && (w0 >> 5) & 31 == 3
        && (w0 >> 10) & 15 == 4
        && w0 & (1 << 24) != 0
        && u32_at(code, 0x38) >> 24 == 1
        && (u32_at(code, 0x3c) >> 24) & 15 == 7
        && u32_at(code, 0x40) & 0xfff == 1
}
