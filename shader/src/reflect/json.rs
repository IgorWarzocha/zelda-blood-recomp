//! Field lookup for the translator's `.res.json`.
//!
//! `json_key` is the older raw search. `member` is the versioned object walk.

use super::scan::{Member, member, skip_ws, token_end};

pub(crate) fn json_slot_mask(doc: &[u8], name: &str) -> u32 {
    let Some(mut text) = json_key(doc, name) else {
        return 0;
    };
    if text.first() != Some(&b'[') {
        return 0;
    }
    text = &text[1..];
    let mut mask = 0u32;
    let mut i = 0;
    while i < text.len() && text[i] != b']' {
        let start = i;
        while i < text.len() && text[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut negative = false;
        if i < text.len() && text[i] == b'-' {
            negative = true;
            i += 1;
        }
        if i < text.len() && text[i].is_ascii_digit() {
            let mut value = 0i64;
            while i < text.len() && text[i].is_ascii_digit() {
                value = value
                    .saturating_mul(10)
                    .saturating_add((text[i] - b'0') as i64);
                i += 1;
            }
            if negative {
                value = -value;
            }
            if (0..32).contains(&value) {
                mask |= 1 << value;
            }
        } else {
            i = start + 1;
        }
    }
    mask
}

pub(crate) fn json_objects<'a>(doc: &'a [u8], name: &str) -> Vec<&'a [u8]> {
    let Some(mut text) = json_key(doc, name) else {
        return Vec::new();
    };
    if text.first() != Some(&b'[') {
        return Vec::new();
    }
    text = &text[1..];
    let mut objects = Vec::new();
    let mut i = 0;
    while i < text.len() && text[i] != b']' {
        if text[i] != b'{' {
            i += 1;
            continue;
        }
        let Some(end) = token_end(&text[i..], 0) else {
            break;
        };
        if end == 0 || text[i + end - 1] != b'}' {
            break;
        }
        objects.push(&text[i..i + end]);
        i += end;
    }
    objects
}

pub(crate) fn json_string_is(value: &[u8], text: &str) -> bool {
    let n = text.len();
    value.len() >= n + 2
        && value[0] == b'"'
        && &value[1..1 + n] == text.as_bytes()
        && value[1 + n] == b'"'
}

pub(crate) fn json_uint(object: &[u8], name: &str) -> Option<u32> {
    let Member::At(value) = member(object, name) else {
        return None;
    };
    let end = token_end(value, 0)?;
    let token = &value[..end];
    if token.is_empty() || !token[0].is_ascii_digit() {
        return None;
    }
    let mut number = 0u32;
    for &byte in token {
        if !byte.is_ascii_digit() {
            return None;
        }
        number = number.checked_mul(10)?.checked_add((byte - b'0') as u32)?;
    }
    Some(number)
}

pub(crate) fn json_i32_bits(object: &[u8], name: &str) -> Option<u32> {
    let Member::At(value) = member(object, name) else {
        return None;
    };
    let end = token_end(value, 0)?;
    let mut token = &value[..end];
    if token.is_empty() {
        return None;
    }
    let negative = token[0] == b'-';
    if negative {
        token = &token[1..];
    }
    if token.is_empty() {
        return None;
    }
    let limit = if negative { 0x8000_0000 } else { 0x7fff_ffff };
    let mut number = 0u32;
    for &byte in token {
        if !byte.is_ascii_digit() {
            return None;
        }
        let digit = (byte - b'0') as u32;
        if number > (limit - digit) / 10 {
            return None;
        }
        number = number * 10 + digit;
    }
    Some(if negative {
        0u32.wrapping_sub(number)
    } else {
        number
    })
}

pub(crate) fn json_int(object: &[u8], name: &str, default: i64) -> i64 {
    json_key(object, name).map(strtol).unwrap_or(default)
}

pub(crate) fn json_str(object: &[u8], name: &str) -> String {
    let Some(value) = json_key(object, name) else {
        return String::new();
    };
    if value.first() != Some(&b'"') {
        return String::new();
    }
    let mut out = String::new();
    for &byte in &value[1..] {
        if byte == b'"' {
            break;
        }
        out.push(byte as char);
    }
    out
}

pub(crate) fn strtol(text: &[u8]) -> i64 {
    let mut i = skip_ws(text, 0);
    let mut negative = false;
    if i < text.len() && text[i] == b'+' {
        i += 1;
    } else if i < text.len() && text[i] == b'-' {
        negative = true;
        i += 1;
    }
    if i >= text.len() || !text[i].is_ascii_digit() {
        return 0;
    }
    let mut value = 0i64;
    while i < text.len() && text[i].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add((text[i] - b'0') as i64);
        i += 1;
    }
    if negative { -value } else { value }
}

pub(crate) fn json_key<'a>(hay: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let mut pattern = Vec::with_capacity(name.len() + 3);
    pattern.push(b'"');
    pattern.extend_from_slice(name.as_bytes());
    pattern.extend_from_slice(b"\":");
    let start = hay
        .windows(pattern.len())
        .position(|window| window == pattern.as_slice())?;
    Some(&hay[skip_ws(hay, start + pattern.len())..])
}

pub(crate) fn member_present(doc: &[u8], name: &str) -> bool {
    !matches!(member(doc, name), Member::Absent)
}
