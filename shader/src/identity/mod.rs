//! Cache identities from `gfx_shader.c`.
//!
//! Code hashes, input ids, and cache keys live in [`keys`]. Packed answer bytes
//! live in [`answers`].

mod answers;
mod keys;

pub(crate) use answers::{
    pack_geometry_answers, pack_legacy_answers, unpack_geometry_answers, unpack_legacy_answers,
};
pub(crate) use keys::{
    cache_key, code_hash, fold_host, fold_tag, input_id, mask_answers, provisional_key, use_name,
};

pub(crate) const KEY_VERSION: u32 = 6;
pub(crate) const IN_VERSION: u32 = 1;
pub(crate) const GS_IN_VERSION: u32 = 2;
/// `"TKSI"` stored-input magic.
pub(crate) const IN_MAGIC: u32 = 0x4953_4b54;
/// `"TKUM"` use-mask magic.
pub(crate) const USE_MAGIC: u32 = 0x4d55_4b54;
pub(crate) const USE_VERSION: u32 = 2;
pub(crate) const ANSWERS_PACKED: usize = 147;
pub(crate) const LEGACY_ANS_SIZE: usize = 152;
pub(crate) const GS_ANS_PACKED: usize = 148;

/// Slots a translation actually read. Everything outside the mask is zero in the input id.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct UseMask {
    pub slots: u32,
    pub attrs: u32,
    pub fouts: u32,
}

pub(crate) fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() < 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..64 {
        let c = match bytes[i] {
            c @ b'A'..=b'F' => c | 0x20,
            c => c,
        };
        let v = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => return None,
        };
        if i % 2 == 0 {
            out[i / 2] = v << 4;
        } else {
            out[i / 2] |= v;
        }
    }
    if bytes[64..]
        .iter()
        .any(|c| !matches!(c, b'\n' | b'\r' | b' ' | b'\t'))
    {
        return None;
    }
    Some(out)
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_identity_accepts_only_trailing_whitespace() {
        let text = format!("{} \n", "ab".repeat(32));
        let parsed = parse_hex32(&text).unwrap();
        assert_eq!(parsed[0], 0xab);
        assert_eq!(parsed[31], 0xab);
        assert!(parse_hex32("zz").is_none());
        assert!(parse_hex32(&format!("{}x", "aa".repeat(32))).is_none());
    }
}
