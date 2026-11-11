//! Code hash, input id, provisional key, cache key, and host-identity folds.

use super::answers::pack_answers;
use super::{ANSWERS_PACKED, IN_VERSION, KEY_VERSION, UseMask};
use crate::sha256::sha256;
use crate::types::{Answers, CONTROL_BYTES, CacheKey, HostCaps, InputId};

pub(crate) fn code_hash(
    stage: u32,
    control: &[u8],
    code: &[u8],
    c1: &[u8],
    geometry: Option<(u32, u32)>,
) -> [u8; 32] {
    debug_assert_eq!(control.len(), CONTROL_BYTES);
    let mut buf = Vec::with_capacity(4 + control.len() + 8 + code.len() + 4 + c1.len() + 12);
    buf.extend_from_slice(&stage.to_le_bytes());
    buf.extend_from_slice(control);
    buf.extend_from_slice(&(code.len() as u64).to_le_bytes());
    buf.extend_from_slice(code);
    buf.extend_from_slice(&(c1.len() as u32).to_le_bytes());
    buf.extend_from_slice(c1);
    if let Some((version, input)) = geometry {
        buf.extend_from_slice(b"TKGS");
        buf.extend_from_slice(&version.to_le_bytes());
        buf.extend_from_slice(&input.to_le_bytes());
    }
    sha256(&buf)
}

pub(crate) fn mask_answers(answers: &Answers, mask: &UseMask) -> Answers {
    let mut out = Answers::default();
    for i in 0..32 {
        if mask.slots & (1 << i) != 0 {
            out.tex[i] = answers.tex[i];
            out.img_type[i] = answers.img_type[i];
            out.img_format[i] = answers.img_format[i];
        }
        if mask.attrs & (1 << i) != 0 {
            out.attr_type[i] = answers.attr_type[i];
        }
    }
    for i in 0..8 {
        if mask.fouts & (1 << i) != 0 {
            out.frag_out_type[i] = answers.frag_out_type[i];
        }
    }
    out.local = answers.local;
    out.shared_bytes = answers.shared_bytes;
    out
}

pub(crate) fn input_id(code_hash: &[u8; 32], masked: &Answers) -> InputId {
    let mut buf = Vec::with_capacity(4 + 4 + 32 + ANSWERS_PACKED);
    buf.extend_from_slice(b"TKSI");
    buf.extend_from_slice(&IN_VERSION.to_le_bytes());
    buf.extend_from_slice(code_hash);
    buf.extend_from_slice(&pack_answers(masked));
    InputId::from(sha256(&buf))
}

pub(crate) fn cache_key(identity: &[u8; 32], input: &InputId) -> CacheKey {
    let mut buf = [0u8; 4 + 4 + 32 + 32];
    buf[..4].copy_from_slice(b"TKSK");
    buf[4..8].copy_from_slice(&KEY_VERSION.to_le_bytes());
    buf[8..40].copy_from_slice(identity);
    buf[40..72].copy_from_slice(input.as_bytes());
    CacheKey::from(sha256(&buf))
}

pub(crate) fn provisional_key(
    identity: &[u8; 32],
    code_hash: &[u8; 32],
    answers: &Answers,
) -> CacheKey {
    let mut buf = Vec::with_capacity(4 + 4 + 32 + 32 + ANSWERS_PACKED);
    buf.extend_from_slice(b"TKSP");
    buf.extend_from_slice(&KEY_VERSION.to_le_bytes());
    buf.extend_from_slice(identity);
    buf.extend_from_slice(code_hash);
    buf.extend_from_slice(&pack_answers(answers));
    CacheKey::from(sha256(&buf))
}

/// `<sha256("TKSU" || translator identity || code hash)>`. Use masks are per translator.
pub(crate) fn use_name(identity: &[u8; 32], code_hash: &[u8; 32]) -> [u8; 32] {
    let mut buf = [0u8; 4 + 32 + 32];
    buf[..4].copy_from_slice(b"TKSU");
    buf[4..36].copy_from_slice(identity);
    buf[36..].copy_from_slice(code_hash);
    sha256(&buf)
}

/// Fold non-default device facts into the translator identity (`TKHO`).
pub(crate) fn fold_host(identity: &mut [u8; 32], caps: &HostCaps) {
    let mut text = format!(
        "TKHO bda={} f64={} sbuf={} sg={},{},{}",
        u8::from(caps.physical_storage),
        u8::from(caps.float64),
        caps.storage_align,
        caps.subgroup.vertex,
        caps.subgroup.fragment,
        caps.subgroup.compute
    );
    if caps.gather_bits != 0 {
        text.push_str(&format!(" gather={}", caps.gather_bits));
    }
    let mut buf = Vec::with_capacity(32 + text.len());
    buf.extend_from_slice(identity);
    buf.extend_from_slice(text.as_bytes());
    *identity = sha256(&buf);
}

/// Fold a geometry (`TKHG`) or matrix (`TKHM`) host answer into the translator identity.
pub(crate) fn fold_tag(identity: &mut [u8; 32], tag: &[u8; 4], value: u32) {
    let mut buf = [0u8; 40];
    buf[..32].copy_from_slice(identity);
    buf[32..36].copy_from_slice(tag);
    buf[36..].copy_from_slice(&value.to_le_bytes());
    *identity = sha256(&buf);
}
