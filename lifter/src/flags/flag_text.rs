//! Scan and rewrite flag helpers inside one instruction's C.
//!
//! The patterns are the ones `recomp/flags.py` matches: `subs64(c, `,
//! `COND_LT(c)`, `c->nzcv`, and the carry helpers.

use super::FlagKind;

pub(crate) fn collect_kinds(code: &str) -> Vec<FlagKind> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < code.len() {
        if let Some((kind, next)) = kind_at(code, index) {
            found.push(kind);
            index = next;
        } else {
            index += 1;
        }
    }
    found
}

fn kind_at(code: &str, index: usize) -> Option<(FlagKind, usize)> {
    if !boundary(code, index) {
        return None;
    }
    let rest = &code[index..];
    let (name, base) = if rest.starts_with("subs") {
        ("subs", "sub")
    } else if rest.starts_with("adds") {
        ("adds", "add")
    } else if rest.starts_with("logic") {
        ("logic", "logic")
    } else {
        return None;
    };
    let after = &rest[name.len()..];
    let (width, tail) = if after.starts_with("64(c, ") {
        (64, "64(c, ")
    } else if after.starts_with("32(c, ") {
        (32, "32(c, ")
    } else {
        return None;
    };
    let kind = match (base, width) {
        ("sub", 32) => FlagKind::Sub32,
        ("sub", 64) => FlagKind::Sub64,
        ("add", 32) => FlagKind::Add32,
        ("add", 64) => FlagKind::Add64,
        ("logic", 32) => FlagKind::Logic32,
        _ => FlagKind::Logic64,
    };
    Some((kind, index + name.len() + tail.len()))
}

pub(crate) fn has_cond(code: &str) -> bool {
    (0..code.len()).any(|index| cond_at(code, index).is_some())
}

fn cond_at(code: &str, index: usize) -> Option<(String, usize)> {
    if !boundary(code, index) {
        return None;
    }
    let rest = &code[index..];
    let after = rest.strip_prefix("COND_")?;
    let bytes = after.as_bytes();
    if bytes.len() >= 5
        && bytes[0].is_ascii_uppercase()
        && bytes[1].is_ascii_uppercase()
        && after[2..].starts_with("(c)")
    {
        let name = after[..2].to_string();
        Some((name, index + "COND_".len() + 2 + "(c)".len()))
    } else {
        None
    }
}

pub(crate) fn has_carry(code: &str, definition: bool) -> bool {
    let mut index = 0;
    while index < code.len() {
        if let Some((is_def, next)) = carry_at(code, index) {
            if is_def == definition {
                return true;
            }
            index = next;
        } else {
            index += 1;
        }
    }
    false
}

fn carry_at(code: &str, index: usize) -> Option<(bool, usize)> {
    if !boundary(code, index) {
        return None;
    }
    let rest = &code[index..];
    let (name, definition) = if rest.starts_with("adcs") {
        ("adcs", true)
    } else if rest.starts_with("sbcs") {
        ("sbcs", true)
    } else if rest.starts_with("adc") {
        ("adc", false)
    } else if rest.starts_with("sbc") {
        ("sbc", false)
    } else {
        return None;
    };
    let after = &rest[name.len()..];
    let tail = if after.starts_with("64(c, ") {
        "64(c, "
    } else if after.starts_with("32(c, ") {
        "32(c, "
    } else {
        return None;
    };
    Some((definition, index + name.len() + tail.len()))
}

pub(crate) fn replace_cond(code: &str, kind: FlagKind) -> String {
    rewrite(code, |code, index| {
        cond_at(code, index).map(|(name, end)| (format!("fc_{}(&F, CC_{name})", kind.token()), end))
    })
}

pub(crate) fn replace_carry(code: &str, definition: bool, kind: FlagKind) -> String {
    rewrite(code, |code, index| {
        let (is_def, end) = carry_at(code, index)?;
        if is_def != definition {
            return None;
        }
        let rest = &code[index..end];
        let width = if rest.contains("64(c, ") { "64" } else { "32" };
        let name = if rest.starts_with("ad") { "adc" } else { "sbc" };
        let name = if definition {
            format!("{name}s{width}")
        } else {
            format!("{name}{width}")
        };
        let text = if definition {
            format!("{name}f(&F, fc_{}(&F, CC_CS), ", kind.token())
        } else {
            format!("{name}f(fc_{}(&F, CC_CS), ", kind.token())
        };
        Some((text, end))
    })
}

pub(crate) fn replace_kind_defs(code: &str) -> String {
    rewrite(code, |code, index| {
        let (kind, end) = kind_at(code, index)?;
        Some((format!("f{}(&F, ", kind.token()), end))
    })
}

pub(crate) fn replace_void_nz(code: &str) -> String {
    rewrite(code, |code, index| {
        let rest = &code[index..];
        if !rest.starts_with("(void)") {
            return None;
        }
        let after = &rest["(void)".len()..];
        let (name, base) = if after.starts_with("subs") {
            ("subs", "sub")
        } else if after.starts_with("adds") {
            ("adds", "add")
        } else {
            return None;
        };
        let tail = &after[name.len()..];
        let width = if tail.starts_with("64(c, ") {
            64
        } else if tail.starts_with("32(c, ") {
            32
        } else {
            return None;
        };
        let end = index + "(void)".len() + name.len() + format!("{width}(c, ").len();
        Some((format!("F.nz = nz_{base}{width}("), end))
    })
}

fn rewrite(code: &str, mut at: impl FnMut(&str, usize) -> Option<(String, usize)>) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < code.len() {
        if let Some((text, end)) = at(code, index) {
            if end <= index {
                out.push(code.as_bytes()[index] as char);
                index += 1;
                continue;
            }
            out.push_str(&text);
            index = end;
        } else {
            out.push(code.as_bytes()[index] as char);
            index += 1;
        }
    }
    out
}

fn boundary(code: &str, index: usize) -> bool {
    index == 0 || !is_ident(code.as_bytes()[index - 1])
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}
