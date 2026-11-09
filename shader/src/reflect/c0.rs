//! NVN 2 compute root layout carried in reflection.

use super::json::json_uint;
use super::scan::member;
use super::scan::{Member, skip_ws};
use crate::types::{C0_ROOT_TABLES, C0_ROOT_WORDS, C0Layout, STORAGE_CANDIDATES_VERSION, Stage};

const C0_BYTES: usize = 0x800;

pub(crate) fn c0_layout(doc: &[u8], stage: Stage, require_c0: bool) -> Option<Option<C0Layout>> {
    let c0 = member(doc, "c0");
    let roots = member(doc, "c0_roots");
    let version = member(doc, "c0_version");
    if matches!(c0, Member::Bad) || matches!(roots, Member::Bad) || matches!(version, Member::Bad) {
        return None;
    }
    if stage == Stage::Geometry
        && (require_c0
            || !matches!(c0, Member::Absent)
            || !matches!(roots, Member::Absent)
            || !matches!(version, Member::Absent))
    {
        return None;
    }
    if matches!(c0, Member::Absent)
        && (!matches!(roots, Member::Absent) || !matches!(version, Member::Absent))
    {
        return None;
    }
    let Member::At(list) = c0 else {
        return if require_c0 { None } else { Some(None) };
    };
    if list.first() != Some(&b'[') || json_uint(doc, "c0_version") != Some(2) {
        return None;
    }
    let Member::At(root_list) = roots else {
        return None;
    };
    if root_list.first() != Some(&b'[') {
        return None;
    }
    let counts = parse_u8_list(list, 4)?;
    let root_counts = parse_u8_list(root_list, C0_ROOT_TABLES)?;
    let mut root_array = [0u8; C0_ROOT_TABLES];
    root_array.copy_from_slice(&root_counts);
    let layout = C0Layout {
        images: counts[0],
        ubos: counts[1],
        ssbos: counts[2],
        textures: counts[3],
        roots: root_array,
    };
    if !c0_valid(&layout) {
        return None;
    }
    if require_c0 {
        // present, which this arm already established
    }
    Some(Some(layout))
}

pub(crate) fn storage_version(doc: &[u8]) -> i32 {
    match member(doc, "storage_candidates_version") {
        Member::Absent => 0,
        Member::Bad => -1,
        Member::At(_) => match json_uint(doc, "storage_candidates_version") {
            Some(version) if version <= STORAGE_CANDIDATES_VERSION as u32 => version as i32,
            _ => -1,
        },
    }
}

pub(crate) fn c0_valid(layout: &C0Layout) -> bool {
    layout.ubos <= 16
        && layout.ssbos <= 16
        && layout.images <= 32
        && layout.textures <= 128
        && layout
            .roots
            .iter()
            .all(|words| *words <= C0_ROOT_WORDS as u8)
        && c0_part(layout, 5) <= C0_BYTES
}

pub(crate) fn c0_part(layout: &C0Layout, part: u32) -> usize {
    let mut at = 0x10usize;
    if part == 0 {
        return at;
    }
    for words in layout.roots {
        at += ((words as usize + 3) & !3) * 4;
    }
    if part == 1 {
        return at;
    }
    at += 16 * layout.ubos as usize;
    if part == 2 {
        return at;
    }
    at += 16 * layout.ssbos as usize;
    if part == 3 {
        return at;
    }
    at += 8 * layout.textures as usize;
    if part == 4 {
        return at;
    }
    at + 8 * layout.images as usize
}

pub(crate) fn parse_u8_list(text: &[u8], count: usize) -> Option<Vec<u8>> {
    if text.first() != Some(&b'[') {
        return None;
    }
    let mut i = 1;
    let mut out = Vec::with_capacity(count);
    for item in 0..count {
        i = skip_ws(text, i);
        if i >= text.len() || !text[i].is_ascii_digit() {
            return None;
        }
        let mut value = 0u32;
        while i < text.len() && text[i].is_ascii_digit() {
            value = value
                .checked_mul(10)?
                .checked_add((text[i] - b'0') as u32)?;
            if value > 255 {
                return None;
            }
            i += 1;
        }
        out.push(value as u8);
        i = skip_ws(text, i);
        let expect = if item + 1 == count { b']' } else { b',' };
        if i >= text.len() || text[i] != expect {
            return None;
        }
        i += 1;
    }
    Some(out)
}
