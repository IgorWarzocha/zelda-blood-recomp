//! Reads `key = value` lines from `totk.ini`.
//!
//! `#`, `;`, and `[section]` lines are skipped. An empty value is unset. A
//! repeated key keeps the later line. The table stops at 512 entries.

use crate::ini_line::{norm_file_key, trim_bytes};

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

#[cfg(test)]
mod tests {
    use super::parse_ini;

    #[test]
    fn later_line_wins_and_quotes_and_comments_follow_the_file() {
        let text = b"\xEF\xBB\xBF# comment\n[display]\nTotk_Volume = \"40\"\nvolume =\nfps_limit = 30\nFPS_LIMIT = 40\n";
        assert_eq!(
            parse_ini(text),
            vec![
                ("VOLUME".to_string(), "40".to_string()),
                ("FPS_LIMIT".to_string(), "40".to_string()),
            ]
        );
    }
}
