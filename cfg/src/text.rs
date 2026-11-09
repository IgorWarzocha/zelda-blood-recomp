//! Decimal parsing shared with the C runtime's `strtol` and `strtod`.
//!
//! Leading C whitespace is skipped. A full parse fails when any byte remains,
//! which is how `cfg_int` and `cfg_double` reject a value. The menu-default
//! path keeps a prefix (`strtod` with a null end pointer), so `1920x1080`
//! contributes 1920. Hexadecimal floats are left unparsed; a setting that uses
//! one takes the menu default.

pub(crate) fn skip_space(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && is_c_space(bytes[i]) {
        i += 1;
    }
    &s[i..]
}

fn is_c_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Whole decimal `i32`, or `None` when `strtol` would not consume `s`.
pub(crate) fn parse_i32_full(s: &str) -> Option<i32> {
    let s = skip_space(s);
    let (neg, rest) = if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else {
        (false, s)
    };
    let bytes = rest.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return None;
    }
    let mut n: i64 = 0;
    let mut overflow = false;
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let digit = i64::from(bytes[i] - b'0');
        if overflow {
            i += 1;
            continue;
        }
        match n.checked_mul(10).and_then(|v| v.checked_add(digit)) {
            Some(next) => n = next,
            None => overflow = true,
        }
        i += 1;
    }
    if i != bytes.len() {
        return None;
    }
    if overflow {
        return Some(if neg { i64::MIN } else { i64::MAX } as i32);
    }
    let signed = if neg { n.wrapping_neg() } else { n };
    Some(signed as i32)
}

/// `strtod` value and the unparsed suffix. `None` when nothing was converted.
pub(crate) fn strtod_parts(s: &str) -> Option<(f64, &str)> {
    let s = skip_space(s);
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    if bytes[0] == b'+' || bytes[0] == b'-' {
        i = 1;
        if i >= bytes.len() {
            return None;
        }
    }
    if let Some(used) = special_len(&s[i..]) {
        let token = &s[..i + used];
        let value = parse_special(token)?;
        return Some((value, &s[i + used..]));
    }
    let mut saw_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        saw_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            saw_digit = true;
            i += 1;
        }
    }
    if !saw_digit {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_digits = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_digits {
            i = j;
        }
    }
    let value = s[..i].parse().ok()?;
    Some((value, &s[i..]))
}

fn special_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let take = |n: usize, word: &[u8]| bytes.len() >= n && bytes[..n].eq_ignore_ascii_case(word);
    if take(8, b"infinity") {
        Some(8)
    } else if take(3, b"inf") || take(3, b"nan") {
        Some(3)
    } else {
        None
    }
}

fn parse_special(token: &str) -> Option<f64> {
    let (neg, word) = if let Some(rest) = token.strip_prefix('+') {
        (false, rest)
    } else if let Some(rest) = token.strip_prefix('-') {
        (true, rest)
    } else {
        (false, token)
    };
    let value = if word.eq_ignore_ascii_case("nan") {
        f64::NAN
    } else if word.eq_ignore_ascii_case("inf") || word.eq_ignore_ascii_case("infinity") {
        f64::INFINITY
    } else {
        return None;
    };
    Some(if neg { -value } else { value })
}

/// Full-string `strtod`. `nan` is rejected, matching `d != d` in `cfg_double`.
pub(crate) fn parse_f64_full(s: &str) -> Option<f64> {
    let (value, rest) = strtod_parts(s)?;
    if !rest.is_empty() || value.is_nan() {
        return None;
    }
    Some(value)
}

/// Prefix `strtod`. An unparsed value is 0, as in `cfg.c` `default_number`.
pub(crate) fn strtod_prefix(s: &str) -> f64 {
    strtod_parts(s).map(|(value, _)| value).unwrap_or(0.0)
}
