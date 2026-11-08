//! Line text shared by the `totk.ini` reader and the preserving writer.
//!
//! Keys are matched the way `cfg.c` matches them: ASCII letters, digits, and
//! `_`, then upper case, with an optional `TOTK_` prefix removed.

pub(crate) struct IniSlot<'a> {
    pub key: &'a str,
    pub value: Option<&'a str>,
    pub dirty: bool,
    pub removed: bool,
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
