//! JSON token walk used by reflection.
//!
//! The walker matches `gfx_shader.c`: one value, bounded depth, and object
//! members that reject duplicates and escaped keys.

pub(crate) enum Member<'a> {
    Absent,
    Bad,
    At(&'a [u8]),
}

pub(crate) fn member<'a>(object: &'a [u8], name: &str) -> Member<'a> {
    let mut i = skip_ws(object, 0);
    if i >= object.len() || object[i] != b'{' {
        return Member::Bad;
    }
    i += 1;
    let mut found = None;
    loop {
        i = skip_ws(object, i);
        if i < object.len() && object[i] == b'}' {
            return match found {
                Some(at) => Member::At(&object[at..]),
                None => Member::Absent,
            };
        }
        if i >= object.len() || object[i] != b'"' {
            return Member::Bad;
        }
        let Some(key_len) = token_end(&object[i..], 0) else {
            return Member::Bad;
        };
        let key = &object[i..i + key_len];
        if key.contains(&b'\\') {
            return Member::Bad;
        }
        i = skip_ws(object, i + key_len);
        if i >= object.len() || object[i] != b':' {
            return Member::Bad;
        }
        i = skip_ws(object, i + 1);
        let matches = key.len() == name.len() + 2 && &key[1..key.len() - 1] == name.as_bytes();
        if matches {
            if found.is_some() {
                return Member::Bad;
            }
            found = Some(i);
        }
        let Some(value_len) = token_end(&object[i..], 0) else {
            return Member::Bad;
        };
        i = skip_ws(object, i + value_len);
        if i < object.len() && object[i] == b'}' {
            return match found {
                Some(at) => Member::At(&object[at..]),
                None => Member::Absent,
            };
        }
        if i >= object.len() || object[i] != b',' {
            return Member::Bad;
        }
        i += 1;
    }
}

pub(crate) fn skip_ws(text: &[u8], mut i: usize) -> usize {
    while i < text.len() && matches!(text[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

pub(crate) fn token_end(text: &[u8], depth: u32) -> Option<usize> {
    let start = skip_ws(text, 0);
    if start >= text.len() || depth > 64 {
        return None;
    }
    let s = &text[start..];
    let rel = token_body(s, depth)?;
    Some(start + rel)
}

pub(crate) fn token_body(text: &[u8], depth: u32) -> Option<usize> {
    if text.is_empty() || depth > 64 {
        return None;
    }
    if text[0] == b'"' {
        let mut i = 1;
        while i < text.len() {
            if text[i] == b'"' {
                return Some(i + 1);
            }
            if text[i] < 32 {
                return None;
            }
            if text[i] != b'\\' {
                i += 1;
                continue;
            }
            i += 1;
            if i >= text.len() {
                return None;
            }
            if text[i] == b'u' {
                for _ in 0..4 {
                    i += 1;
                    if i >= text.len() || !text[i].is_ascii_hexdigit() {
                        return None;
                    }
                }
            } else if !matches!(
                text[i],
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't'
            ) {
                return None;
            }
            i += 1;
        }
        return None;
    }
    if text[0] == b'{' || text[0] == b'[' {
        let object = text[0] == b'{';
        let close = if object { b'}' } else { b']' };
        let mut i = skip_ws(text, 1);
        if i < text.len() && text[i] == close {
            return Some(i + 1);
        }
        loop {
            if object {
                if i >= text.len() || text[i] != b'"' {
                    return None;
                }
                let key = token_end(&text[i..], depth + 1)?;
                i = skip_ws(text, i + key);
                if i >= text.len() || text[i] != b':' {
                    return None;
                }
                i += 1;
            }
            let value = token_end(&text[i..], depth + 1)?;
            i = skip_ws(text, i + value);
            if i >= text.len() {
                return None;
            }
            if text[i] == close {
                return Some(i + 1);
            }
            if text[i] != b',' {
                return None;
            }
            i = skip_ws(text, i + 1);
        }
    }
    for literal in [b"true".as_slice(), b"false".as_slice(), b"null".as_slice()] {
        if text.starts_with(literal) {
            return Some(literal.len());
        }
    }
    let mut i = usize::from(text[0] == b'-');
    if i >= text.len() || !text[i].is_ascii_digit() {
        return None;
    }
    if text[i] == b'0' {
        i += 1;
    } else {
        while i < text.len() && text[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < text.len() && text[i] == b'.' {
        i += 1;
        if i >= text.len() || !text[i].is_ascii_digit() {
            return None;
        }
        while i < text.len() && text[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < text.len() && matches!(text[i], b'e' | b'E') {
        i += 1;
        if i < text.len() && matches!(text[i], b'+' | b'-') {
            i += 1;
        }
        if i >= text.len() || !text[i].is_ascii_digit() {
            return None;
        }
        while i < text.len() && text[i].is_ascii_digit() {
            i += 1;
        }
    }
    Some(i)
}
