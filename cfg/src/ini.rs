//! Parses settings and renders preserving edits to `totk.ini`.
//!
//! The reader skips comments and sections, ignores empty values, and keeps
//! the last value for a repeated key. The writer updates the last active line
//! of a dirty key, inserting it after its commented example or at the end of
//! its section if absent. Removed keys drop active lines and keep the examples.

use crate::sections;

pub const MAX_ENTRIES: usize = 512;

pub(crate) fn parse_ini(bytes: &[u8]) -> Vec<(String, String)> {
    let mut text = bytes;
    if text.starts_with(&[0xEF, 0xBB, 0xBF]) {
        text = &text[3..];
    }
    let mut entries = Vec::new();
    let mut p = 0;
    while p < text.len() && text[p] != 0 {
        let start = p;
        while p < text.len() && text[p] != 0 && text[p] != b'\n' {
            p += 1;
        }
        let mut line = &text[start..p];
        if p < text.len() && text[p] == b'\n' {
            p += 1;
        }
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        push_line(&mut entries, trim_bytes(line));
    }
    entries
}

fn push_line(entries: &mut Vec<(String, String)>, line: &[u8]) {
    if line.is_empty() || matches!(line[0], b'#' | b';' | b'[') {
        return;
    }
    let Some(eq) = line.iter().position(|b| *b == b'=') else {
        return;
    };
    let key = norm_file_key(trim_bytes(&line[..eq]));
    let mut value = trim_bytes(&line[eq + 1..]).to_vec();
    if value.len() >= 2 && value[0] == b'"' && *value.last().unwrap() == b'"' {
        value = value[1..value.len() - 1].to_vec();
    }
    if key.is_empty() || value.is_empty() {
        return;
    }
    let value = String::from_utf8_lossy(&value).into_owned();
    if let Some(slot) = entries.iter_mut().find(|(name, _)| name == &key) {
        slot.1 = value;
        return;
    }
    if entries.len() < MAX_ENTRIES {
        entries.push((key, value));
    }
}

pub(crate) struct IniSlot<'a> {
    pub key: &'a str,
    pub value: Option<&'a str>,
    pub dirty: bool,
    pub removed: bool,
}

pub(crate) fn render_ini(original: &[u8], slots: &[IniSlot<'_>]) -> Vec<u8> {
    let lines = split_lines(original);
    let eol: &[u8] = if original.windows(2).any(|pair| pair == b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    let (replace, drop, mut after) = plan(&lines, slots);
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

// -2 leaves the slot uninserted; -1 appends it in a new section.
// A non-negative index inserts after that line.
pub(crate) fn plan(
    lines: &[&[u8]],
    slots: &[IniSlot<'_>],
) -> (Vec<Option<usize>>, Vec<bool>, Vec<i32>) {
    let mut replace = vec![None; lines.len()];
    let mut drop = vec![false; lines.len()];
    let mut after = vec![-2i32; slots.len()];
    for (index, slot) in slots.iter().enumerate() {
        if slot.removed {
            mark_dropped(lines, slot.key, &mut drop);
        }
        if !slot.dirty {
            continue;
        }
        if let Some(last) = last_active(lines, slot.key) {
            replace[last] = Some(index);
            continue;
        }
        after[index] = insert_after(lines, slot.key);
    }
    (replace, drop, after)
}

fn mark_dropped(lines: &[&[u8]], key: &str, drop: &mut [bool]) {
    for (i, line) in lines.iter().enumerate() {
        let text = line_text(line, i == 0);
        if line_key(&text, false).as_deref() == Some(key) {
            drop[i] = true;
        }
    }
}

fn last_active(lines: &[&[u8]], key: &str) -> Option<usize> {
    let mut last = None;
    for (i, line) in lines.iter().enumerate() {
        let text = line_text(line, i == 0);
        if line_key(&text, false).as_deref() == Some(key) {
            last = Some(i);
        }
    }
    last
}

fn insert_after(lines: &[&[u8]], key: &str) -> i32 {
    let want = sections::section_heading(key);
    let mut in_section = false;
    let mut example = None;
    let mut tail = None;
    if want.is_some() {
        for (i, line) in lines.iter().enumerate() {
            let text = line_text(line, i == 0);
            if let Some(section) = line_section(&text) {
                in_section = Some(section.as_str()) == want;
                if in_section {
                    tail = Some(i);
                }
                continue;
            }
            if !in_section {
                continue;
            }
            if !text.is_empty() {
                tail = Some(i);
            }
            if line_key(&text, true).as_deref() == Some(key) {
                example = Some(i);
            }
        }
    }
    example.or(tail).map(|i| i as i32).unwrap_or(-1)
}

pub(crate) fn norm_file_key(key: &[u8]) -> String {
    let mut upper = key.to_ascii_uppercase();
    if upper.starts_with(b"TOTK_") {
        upper.drain(..5);
    }
    String::from_utf8_lossy(&upper).into_owned()
}

pub(crate) fn trim_bytes(mut text: &[u8]) -> &[u8] {
    while text.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
        text = &text[1..];
    }
    while text
        .last()
        .is_some_and(|b| *b == b' ' || *b == b'\t' || *b == b'\r')
    {
        text = &text[..text.len() - 1];
    }
    text
}

pub(crate) fn split_lines(text: &[u8]) -> Vec<&[u8]> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut at = 0;
    let count = text.iter().filter(|b| **b == b'\n').count() + 1;
    for _ in 0..count {
        let start = at;
        while at < text.len() && text[at] != b'\n' {
            at += 1;
        }
        if at < text.len() {
            at += 1;
        }
        lines.push(&text[start..at]);
    }
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

pub(crate) fn line_text(line: &[u8], first: bool) -> Vec<u8> {
    let mut text = line;
    if first && text.starts_with(&[0xEF, 0xBB, 0xBF]) {
        text = &text[3..];
    }
    while text.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        text = &text[..text.len() - 1];
    }
    if text.len() > 1023 {
        text = &text[..1023];
    }
    trim_bytes(text).to_vec()
}

pub(crate) fn line_key(text: &[u8], comment: bool) -> Option<String> {
    let mut text = text;
    if comment {
        if text.first() != Some(&b'#') && text.first() != Some(&b';') {
            return None;
        }
        text = &text[1..];
        while text.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            text = &text[1..];
        }
    }
    if text.is_empty() || matches!(text[0], b'#' | b';' | b'[') {
        return None;
    }
    let eq = text.iter().position(|b| *b == b'=')?;
    let mut n = eq;
    while n > 0 && (text[n - 1] == b' ' || text[n - 1] == b'\t') {
        n -= 1;
    }
    if n == 0 || n >= 128 {
        return None;
    }
    if text[..n]
        .iter()
        .any(|b| !b.is_ascii_alphanumeric() && *b != b'_')
    {
        return None;
    }
    Some(norm_file_key(&text[..n]))
}

pub(crate) fn line_section(text: &[u8]) -> Option<String> {
    if text.first() != Some(&b'[') {
        return None;
    }
    let end = text.iter().position(|b| *b == b']')?;
    let mut inner = text[1..end].to_vec();
    if inner.len() >= 128 {
        inner.truncate(127);
    }
    let inner = trim_bytes(&inner).to_ascii_lowercase();
    Some(String::from_utf8_lossy(&inner).into_owned())
}
