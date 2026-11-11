//! Descriptor records built from `cbufs`, `sbufs`, `textures`, and `images`.

use super::built::Built;
use super::c0::c0_part;
use super::json::{json_int, json_key, json_str, json_uint};
use super::native::{native_source, native_word_code, pointer_offsets};
use super::scan::{Member, member, token_end};
use crate::request::FMT_NAMES;
use crate::types::{
    C0Layout, Resource, SSBO_FAULT_BUFFER, SSBO_GUARDED, SSBO_WRITTEN, STORAGE_CANDIDATES_MAX,
    STORAGE_CANDIDATES_VERSION, STORAGE_POINTER_DEPTH, Stage,
};

pub(crate) fn finish(built: Vec<Built>) -> Vec<Resource> {
    built.into_iter().map(Built::into_resource).collect()
}

pub(crate) fn add_res(
    kind: usize,
    object: &[u8],
    stage: Stage,
    c0: Option<&C0Layout>,
) -> Option<Built> {
    let mut built = Built {
        binding: json_int(object, "binding", 0) as u16,
        slot: -1,
        sampler_type: 0,
        format: 0,
        flags: 0,
        cbuf_slot: -1,
        handle: 0,
        count: 1,
        separate: false,
        native_table: 0,
        native_view_binding: 0,
        native_word_code: Vec::new(),
        native_byte_mask: 0,
        native_byte_residue: 0,
        pointer_offsets: Vec::new(),
        pointer_bad: false,
    };
    if kind <= 1 {
        built.slot = json_int(object, "slot", -1) as i16;
        if kind == 1 {
            built.cbuf_slot = json_int(object, "cb_slot", -1) as i8;
            built.handle = json_int(object, "cb_offset", 0) as u16;
            built.flags = json_int(object, "flags", 0) as u8;
            match pointer_offsets(object, built.flags) {
                Some(offsets) => built.pointer_offsets = offsets,
                None => built.pointer_bad = true,
            }
            if let Member::At(map) = member(object, "native_map") {
                built.native_table = 255;
                if built.slot == -1
                    && built.flags == 0
                    && !built.pointer_bad
                    && built.pointer_offsets.is_empty()
                {
                    if let Some((handle, slot)) = native_source(stage, map) {
                        built.cbuf_slot = 0;
                        built.handle = handle;
                        built.slot = slot;
                        built.native_table = 2;
                        built.native_view_binding = json_uint(map, "view_binding")
                            .and_then(|n| u16::try_from(n).ok())
                            .unwrap_or(0);
                    }
                }
                return Some(built);
            }
            if let Some(layout) = c0 {
                let off = built.handle as i32 * 4;
                let ub = c0_part(layout, 1) as i32;
                let sb = c0_part(layout, 2) as i32;
                let end = c0_part(layout, 3) as i32;
                if (built.flags & SSBO_GUARDED) == 0
                    && built.cbuf_slot == 0
                    && off >= ub
                    && off < end
                    && (off - ub) % 16 == 0
                {
                    let bytes = if off < sb {
                        0x210 + (off - ub)
                    } else {
                        0x310 + (off - sb)
                    };
                    built.handle = (bytes / 4) as u16;
                }
            }
        }
        return Some(built);
    }
    let format = json_str(object, "format");
    built.sampler_type = json_int(object, "type", 0) as u16;
    built.format = fmt_code(&format);
    built.flags = json_int(object, "flags", 0) as u8;
    built.cbuf_slot = json_int(object, "cbuf_slot", -1) as i8;
    let handle = json_int(object, "handle", 0);
    built.handle = handle as u16;
    built.count = json_int(object, "array", 1) as u16;
    built.separate = json_key(object, "separate").is_some_and(|value| value.first() == Some(&b't'));
    if let Member::At(table) = member(object, "native_table") {
        built.native_table = 255;
        let table_end = token_end(table, 0)?;
        let table = &table[..table_end];
        let source = native_source(stage, table);
        let array = json_uint(object, "array");
        let word = source.and_then(|(handle, slot)| {
            let mut view = Built {
                handle,
                slot,
                ..blank_view()
            };
            if !native_word_code(&mut view, table) {
                return None;
            }
            Some((handle, slot, view.native_word_code))
        });
        let mask = json_uint(table, "byte_mask");
        let residue = json_uint(table, "byte_residue");
        if kind == 2
            && source.is_some()
            && array == Some(0)
            && (built.sampler_type & !(0x100 | 0x400)) == 3
            && !built.separate
            && word.is_some()
            && mask.is_some()
            && residue.is_some()
        {
            let mask = mask.unwrap_or(0);
            let residue = residue.unwrap_or(0);
            if mask & mask.wrapping_add(1) == 0 && residue & !mask == 0 {
                let (handle, slot, code) = word.unwrap_or((0, 0, Vec::new()));
                built.cbuf_slot = 0;
                built.handle = handle;
                built.slot = slot;
                built.native_word_code = code;
                built.native_byte_mask = mask;
                built.native_byte_residue = residue;
                built.native_table = 1;
                built.count = 0;
                return Some(built);
            }
        }
        return Some(built);
    }
    built.slot = handle_slot(kind, built.cbuf_slot as i64, handle, built.separate);
    if let Some(layout) = c0 {
        if built.cbuf_slot <= 0 || built.cbuf_slot == 2 {
            let bytes = (handle & 0x3fff) * 4;
            let part = if kind == 3 { 4 } else { 3 };
            let at = c0_part(layout, part) as i64;
            let n = if kind == 3 {
                layout.images
            } else {
                layout.textures
            } as i64;
            built.slot = if bytes >= at && bytes < at + 8 * n && (bytes - at) % 8 == 0 {
                ((bytes - at) / 8) as i16
            } else {
                -1
            };
        }
    }
    Some(built)
}

pub(crate) fn blank_view() -> Built {
    Built {
        binding: 0,
        slot: 0,
        sampler_type: 0,
        format: 0,
        flags: 0,
        cbuf_slot: 0,
        handle: 0,
        count: 0,
        separate: false,
        native_table: 0,
        native_view_binding: 0,
        native_word_code: Vec::new(),
        native_byte_mask: 0,
        native_byte_residue: 0,
        pointer_offsets: Vec::new(),
        pointer_bad: false,
    }
}

pub(crate) fn handle_slot(kind: usize, cbuf_slot: i64, handle: i64, separate: bool) -> i16 {
    if cbuf_slot >= 0 && cbuf_slot != 2 {
        return -1;
    }
    let bytes = (handle & 0x3fff) * 4;
    if kind == 3 {
        return if (0x120..0x168).contains(&bytes) {
            ((bytes - 0x120) / 8) as i16
        } else {
            -1
        };
    }
    if separate {
        return if (0x168..0x568).contains(&bytes) {
            ((bytes - 0x168) / 8) as i16
        } else {
            -1
        };
    }
    if (0x20..0x120).contains(&bytes) {
        ((bytes - 0x20) / 8) as i16
    } else {
        -1
    }
}

pub(crate) fn fmt_code(name: &str) -> u8 {
    FMT_NAMES
        .iter()
        .skip(1)
        .position(|item| *item == name)
        .map(|index| index as u8 + 1)
        .unwrap_or(0)
}

pub(crate) fn check_resources(kinds: &[Vec<Built>; 4], storage_version: i32) -> Option<()> {
    let mut native_views = Vec::new();
    for kind in 2..4 {
        for resource in &kinds[kind] {
            if resource.native_table != 0
                && (resource.native_table != 1 || resource.slot < 0 || resource.slot >= 16)
            {
                return None;
            }
            if resource.native_table != 0 {
                native_views.push((resource.binding, resource.slot, resource.handle));
            }
        }
    }
    let mut native_maps = Vec::new();
    let mut pointer_slots = [false; STORAGE_CANDIDATES_MAX];
    let mut fault_buffers = 0;
    let mut guarded = false;
    for resource in &kinds[1] {
        if resource.flags & SSBO_FAULT_BUFFER != 0 {
            if resource.flags != (SSBO_FAULT_BUFFER | SSBO_WRITTEN)
                || resource.slot != -2
                || resource.cbuf_slot != -1
                || resource.handle != 0
                || resource.count != 1
                || resource.native_table != 0
                || resource.pointer_count() != 0
                || storage_version != STORAGE_CANDIDATES_VERSION as i32
            {
                return None;
            }
            fault_buffers += 1;
            continue;
        }
        guarded |= resource.flags & SSBO_GUARDED != 0;
        if resource.native_table != 0 {
            if resource.native_table != 2
                || resource.slot < 0
                || resource.slot >= 16
                || !native_views.contains(&(
                    resource.native_view_binding,
                    resource.slot,
                    resource.handle,
                ))
                || native_maps.contains(&resource.native_view_binding)
            {
                return None;
            }
            native_maps.push(resource.native_view_binding);
        }
        let pointers = resource.pointer_count();
        if pointers > STORAGE_POINTER_DEPTH as u32
            || ((resource.flags & SSBO_GUARDED) != 0
                && storage_version != STORAGE_CANDIDATES_VERSION as i32)
        {
            return None;
        }
        if pointers != 0 {
            if resource.slot < 0
                || resource.slot as usize >= STORAGE_CANDIDATES_MAX
                || pointer_slots[resource.slot as usize]
            {
                return None;
            }
            pointer_slots[resource.slot as usize] = true;
        }
    }
    if native_views.len() != native_maps.len()
        || fault_buffers != usize::from(guarded || !native_views.is_empty())
    {
        return None;
    }
    Some(())
}
