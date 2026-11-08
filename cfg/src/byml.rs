//! Little-endian BYML hash nodes, versions 2 through 7.
//!
//! A hash header is `{u8 0xC1, u24 count}` and each entry is `{u24 key, u8 type,
//! u32 value}`. An int (`0xD1`) is stored in the entry. The two heap sizes are
//! the `Size` ints under `Heaps`.

pub(crate) fn add_heap_sizes(raw: &mut [u8], extra: i32) -> bool {
    if raw.len() < 16 || &raw[..2] != b"YB" {
        return false;
    }
    let ver = u16::from_le_bytes([raw[2], raw[3]]);
    if !(2..=7).contains(&ver) {
        return false;
    }
    let Some(keys) = u32_at(raw, 4) else {
        return false;
    };
    let Some(root) = u32_at(raw, 12) else {
        return false;
    };
    let found = {
        let byml = Byml {
            raw,
            keys: keys as usize,
        };
        let Some(heaps_at) = field(&byml, root as usize, "Heaps", 0xc1) else {
            return false;
        };
        let Some(heaps) = u32_at(raw, heaps_at) else {
            return false;
        };
        let dta = heap_size(&byml, heaps as usize, "DynamicTextureAllocatorMem");
        let gfx = heap_size(&byml, heaps as usize, "Graphics");
        match (dta, gfx) {
            (Some(dta), Some(gfx)) => (dta, gfx),
            _ => return false,
        }
    };
    add_i32(raw, found.0, extra);
    add_i32(raw, found.1, extra);
    true
}

struct Byml<'a> {
    raw: &'a [u8],
    keys: usize,
}

fn field(byml: &Byml<'_>, node: usize, name: &str, ty: u8) -> Option<usize> {
    let head = u32_at(byml.raw, node)?;
    if head & 0xff != 0xc1 {
        return None;
    }
    for i in 0..(head >> 8) {
        let at = node + 4 + 8 * i as usize;
        let entry = u32_at(byml.raw, at)?;
        let key = key_name(byml, entry & 0xff_ffff)?;
        if key == name {
            if (entry >> 24) as u8 == ty {
                return Some(node + 8 + 8 * i as usize);
            }
            return None;
        }
    }
    None
}

fn heap_size(byml: &Byml<'_>, heaps: usize, name: &str) -> Option<usize> {
    let at = field(byml, heaps, name, 0xc1)?;
    let node = u32_at(byml.raw, at)? as usize;
    field(byml, node, "Size", 0xd1)
}

fn key_name<'a>(byml: &Byml<'a>, index: u32) -> Option<&'a str> {
    let head = u32_at(byml.raw, byml.keys)?;
    if head & 0xff != 0xc2 || index >= head >> 8 {
        return None;
    }
    let at = u32_at(byml.raw, byml.keys + 4 + 4 * index as usize)? as usize;
    let start = byml.keys.checked_add(at)?;
    let rest = byml.raw.get(start..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    std::str::from_utf8(&rest[..end]).ok()
}

fn u32_at(raw: &[u8], off: usize) -> Option<u32> {
    let bytes = raw.get(off..off + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn add_i32(raw: &mut [u8], at: usize, extra: i32) {
    let Some(bytes) = raw.get(at..at + 4) else {
        return;
    };
    let mut buf = [0u8; 4];
    buf.copy_from_slice(bytes);
    let value = i32::from_le_bytes(buf).wrapping_add(extra);
    raw[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
