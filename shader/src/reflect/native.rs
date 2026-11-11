//! Native bindless word programs and guarded storage pointer chains.

use super::built::Built;
use super::json::json_uint;
use super::scan::{Member, member, skip_ws, token_end};
use crate::types::{SSBO_GUARDED, STORAGE_CANDIDATES_MAX, STORAGE_POINTER_DEPTH, Stage, WordOp};

pub(crate) fn pointer_offsets(object: &[u8], flags: u8) -> Option<Vec<u32>> {
    let Member::At(mut value) = member(object, "pointer_offsets") else {
        return Some(Vec::new());
    };
    if matches!(member(object, "pointer_offsets"), Member::Bad) {
        return None;
    }
    if value.first() != Some(&b'[') {
        return None;
    }
    value = &value[1..];
    let start = skip_ws(value, 0);
    if start < value.len() && value[start] == b']' {
        return Some(Vec::new());
    }
    if (flags & SSBO_GUARDED) == 0 {
        return None;
    }
    let slot = json_uint(object, "slot")?;
    let cb = json_uint(object, "cb_slot")?;
    let off = json_uint(object, "cb_offset")?;
    if slot >= STORAGE_CANDIDATES_MAX as u32 || cb > 20 || cb == 2 || off > u16::MAX as u32 {
        return None;
    }
    value = &value[start..];
    let mut offsets = Vec::new();
    loop {
        let end = token_end(value, 0)?;
        if end == 0 || offsets.len() == STORAGE_POINTER_DEPTH {
            return None;
        }
        let mut number = 0u32;
        for &byte in &value[..end] {
            if !byte.is_ascii_digit() {
                return None;
            }
            number = number.checked_mul(10)?.checked_add((byte - b'0') as u32)?;
        }
        if number & 3 != 0 {
            return None;
        }
        offsets.push(number);
        let after = skip_ws(value, end);
        if after < value.len() && value[after] == b']' {
            return Some(offsets);
        }
        if after >= value.len() || value[after] != b',' {
            return None;
        }
        value = &value[skip_ws(value, after + 1)..];
    }
}

pub(crate) fn native_source(stage: Stage, table: &[u8]) -> Option<(u16, i16)> {
    let base: i32 = match stage {
        Stage::Vertex => 0x110,
        Stage::Fragment => 0x510,
        Stage::Geometry => 0x410,
        Stage::Task => 0x670,
        Stage::Mesh => 0x770,
        _ => return None,
    };
    if table.first() != Some(&b'{')
        || json_uint(table, "version") != Some(10)
        || json_uint(table, "cb_slot") != Some(0)
    {
        return None;
    }
    let off = json_uint(table, "cb_offset")? as i32;
    let base_words = base / 4;
    if off < base_words || off >= (base + 0x100) / 4 || (off - base_words) % 4 != 0 {
        return None;
    }
    Some((off as u16, ((off - base_words) / 4) as i16))
}

pub(crate) fn native_word_code(built: &mut Built, table: &[u8]) -> bool {
    let Member::At(value) = member(table, "word_code") else {
        return false;
    };
    if value.starts_with(b"null") {
        return true;
    }
    if value.first() != Some(&b'[') {
        return false;
    }
    let mut rest = &value[1..];
    let mut code = Vec::new();
    loop {
        let start = skip_ws(rest, 0);
        rest = &rest[start..];
        if rest.first().is_none_or(|byte| !byte.is_ascii_digit()) {
            return false;
        }
        let mut number = 0u32;
        let mut i = 0;
        while i < rest.len() && rest[i].is_ascii_digit() {
            let digit = (rest[i] - b'0') as u32;
            number = match number.checked_mul(10).and_then(|n| n.checked_add(digit)) {
                Some(n) => n,
                None => return false,
            };
            i += 1;
        }
        code.push(number);
        let after = skip_ws(rest, i);
        if after < rest.len() && rest[after] == b']' {
            break;
        }
        if after >= rest.len() || rest[after] != b',' {
            return false;
        }
        rest = &rest[after + 1..];
    }
    if built.slot < 0 {
        return false;
    }
    let base = built.handle as u32 - built.slot as u32 * 4;
    let mut depth = 0u32;
    let mut expressions = 0u32;
    let mut i = 0;
    while i < code.len() {
        let op = code[i];
        i += 1;
        if op == WordOp::Const as u32 {
            if i == code.len() {
                return false;
            }
            i += 1;
            depth += 1;
        } else if op == WordOp::Cbuf as u32 {
            if code.len() - i < 2 {
                return false;
            }
            let slot = code[i];
            let off = code[i + 1];
            i += 2;
            let in_root = slot == 0 && off >= base && off < base + 64 && (off - base) % 4 == 0;
            let in_other = (3..=20).contains(&slot) && slot != 17 && off < 16384;
            if !in_root && !in_other {
                return false;
            }
            depth += 1;
        } else if op == WordOp::Unknown as u32 {
            depth += 1;
        } else if op == WordOp::Load as u32 {
            if depth == 0 || i == code.len() {
                return false;
            }
            let off = code[i];
            i += 1;
            if off < base || off >= base + 64 || (off - base) % 4 != 0 {
                return false;
            }
        } else if op == WordOp::List as u32 {
            if depth < 2 || code.len() - i < 2 {
                return false;
            }
            let off = code[i];
            let delta = code[i + 1];
            i += 2;
            if off < base || off >= base + 64 || (off - base) % 4 != 0 || delta & 3 != 0 {
                return false;
            }
            depth -= 1;
        } else if op == WordOp::Loop as u32 {
            if depth == 0 {
                return false;
            }
        } else if op == WordOp::End as u32 {
            if depth != 1 {
                return false;
            }
            depth = 0;
            expressions += 1;
        } else {
            let args: u32 = if op == WordOp::Not as u32 {
                1
            } else if op == WordOp::Select as u32 {
                3
            } else {
                2
            };
            let binary = (WordOp::Add as u32..=WordOp::Select as u32).contains(&op)
                || op == WordOp::Min as u32
                || op == WordOp::Max as u32;
            if !binary || depth < args {
                return false;
            }
            depth -= args - 1;
        }
    }
    if depth != 0 || expressions == 0 {
        return false;
    }
    built.native_word_code = code;
    true
}
