//! Where each dirty or removed key lands in an existing `totk.ini`.
//!
//! `-2` means the key is not inserted. `-1` means its section is missing, so
//! the writer appends one. A non-negative index inserts after that line.

use crate::ini_line::{line_key, line_section, line_text, IniSlot};
use crate::sections;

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
