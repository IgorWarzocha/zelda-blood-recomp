//! Rewrites only the dirty and removed keys of `totk.ini`.
//!
//! The last active line of a dirty key changes. A missing key is inserted after
//! its commented example, or at the end of its section. A section the file lacks
//! is appended. Removed keys drop active lines and keep the examples.

use crate::ini_line::split_lines;
use crate::ini_plan;
use crate::sections;

pub(crate) use crate::ini_line::IniSlot;

pub(crate) fn render_ini(original: &[u8], slots: &[IniSlot<'_>]) -> Vec<u8> {
    let lines = split_lines(original);
    let eol: &[u8] = if original.windows(2).any(|pair| pair == b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    let (replace, drop, mut after) = ini_plan::plan(&lines, slots);
    let mut out = emit_existing(&lines, slots, &replace, &drop, &after, eol);
    append_new_sections(&mut out, slots, &mut after, eol);
    out
}

fn emit_existing(
    lines: &[&[u8]],
    slots: &[IniSlot<'_>],
    replace: &[Option<usize>],
    drop: &[bool],
    after: &[i32],
    eol: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if drop[i] {
        } else if let Some(e) = replace[i] {
            if let Some(value) = slots[e].value {
                rewrite(&mut out, line, i == 0, value, eol);
            }
        } else {
            out.extend_from_slice(line);
        }
        insert_at(&mut out, slots, after, i as i32, eol);
    }
    out
}

fn insert_at(out: &mut Vec<u8>, slots: &[IniSlot<'_>], after: &[i32], line: i32, eol: &[u8]) {
    for (e, slot) in slots.iter().enumerate() {
        if after[e] != line {
            continue;
        }
        if out.last() != Some(&b'\n') && !out.is_empty() {
            out.extend_from_slice(eol);
        }
        if let Some(value) = slot.value {
            put_entry(out, slot.key, value, eol);
        }
    }
}

fn append_new_sections(out: &mut Vec<u8>, slots: &[IniSlot<'_>], after: &mut [i32], eol: &[u8]) {
    let mut e = 0;
    while e < slots.len() {
        if after[e] != -1 {
            e += 1;
            continue;
        }
        let want = sections::section_heading(slots[e].key);
        if out.last() != Some(&b'\n') && !out.is_empty() {
            out.extend_from_slice(eol);
        }
        if let Some(want) = want {
            if !out.is_empty() {
                out.extend_from_slice(eol);
            }
            out.push(b'[');
            out.extend_from_slice(want.as_bytes());
            out.push(b']');
            out.extend_from_slice(eol);
        }
        if let Some(value) = slots[e].value {
            put_entry(out, slots[e].key, value, eol);
        }
        let mut f = e + 1;
        while f < slots.len() && want.is_some() {
            if after[f] == -1 && sections::section_heading(slots[f].key) == want {
                if let Some(value) = slots[f].value {
                    put_entry(out, slots[f].key, value, eol);
                }
                after[f] = -3;
            }
            f += 1;
        }
        e += 1;
    }
}

fn rewrite(out: &mut Vec<u8>, line: &[u8], first: bool, value: &str, eol: &[u8]) {
    let mut text = line;
    if first && text.starts_with(&[0xEF, 0xBB, 0xBF]) {
        out.extend_from_slice(&text[..3]);
        text = &text[3..];
    }
    let Some(eq) = text.iter().position(|b| *b == b'=') else {
        out.extend_from_slice(line);
        return;
    };
    let mut kn = eq;
    while kn > 0 && (text[kn - 1] == b' ' || text[kn - 1] == b'\t') {
        kn -= 1;
    }
    out.extend_from_slice(&text[..kn]);
    out.extend_from_slice(b" = ");
    out.extend_from_slice(value.as_bytes());
    if text.last() == Some(&b'\n') {
        out.extend_from_slice(eol);
    }
}

fn put_entry(out: &mut Vec<u8>, key: &str, value: &str, eol: &[u8]) {
    for byte in key.bytes() {
        out.push(byte.to_ascii_lowercase());
    }
    out.extend_from_slice(b" = ");
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(eol);
}
