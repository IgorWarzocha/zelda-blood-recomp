//! Decimal parsing matching the C runtime's `strtol` and `strtod`,
//! backed by `blood/cfg`.

use blood_ffi::cfg as zb;

pub(crate) fn skip_space(s: &str) -> &str {
    &s[zb::skip_space_idx(s.as_bytes())..]
}

/// Whole decimal `i32`, or `None` when `strtol` would not consume `s`.
pub(crate) fn parse_i32_full(s: &str) -> Option<i32> {
    zb::parse_i32_full(s.as_bytes())
}

/// `strtod` value and the unparsed suffix. `None` when nothing was converted.
pub(crate) fn strtod_parts(s: &str) -> Option<(f64, &str)> {
    let (kind, start, end) = zb::scan_f64_prefix(s.as_bytes());
    let value = match kind {
        zb::FLOAT_FINITE => s[start..end].parse::<f64>().ok()?,
        zb::FLOAT_POS_INF => f64::INFINITY,
        zb::FLOAT_NEG_INF => f64::NEG_INFINITY,
        zb::FLOAT_NAN => f64::NAN,
        _ => return None,
    };
    Some((value, &s[end..]))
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
