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
        "TKHO f64={} sbuf={} sg={},{},{}",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{UseMask, hex_encode};
    use crate::types::{
        CONTROL_BYTES, SampleClass, ScalarType, Stage, SubgroupSizes, TextureAnswer, TextureShape,
    };

    fn identity() -> [u8; 32] {
        [0x11; 32]
    }

    fn vs_control() -> Vec<u8> {
        let mut control = vec![0u8; CONTROL_BYTES];
        control[0x700..0x704].copy_from_slice(&0x40u32.to_le_bytes());
        control[0x704..0x708].copy_from_slice(&0x40u32.to_le_bytes());
        control
    }

    #[test]
    fn vertex_ids_match_the_c_layout() {
        let control = vs_control();
        let code = vec![0u8; 0x40];
        let hash = code_hash(Stage::Vertex as u32, &control, &code, &[], None);
        assert_eq!(
            hex_encode(&hash),
            "605fc97062a4e3b9e049ea05a28de4c91d281291b0d0fdcb132c8ee36fac8564"
        );
        let id = identity();
        let answers = Answers::default();
        assert_eq!(
            hex_encode(provisional_key(&id, &hash, &answers).as_bytes()),
            "b7b00280eb88ea7cd6726899c78a0631cf01daaf6023ba267aada57066d328c3"
        );
        let masked = mask_answers(&answers, &UseMask::default());
        let iid = input_id(&hash, &masked);
        assert_eq!(
            hex_encode(iid.as_bytes()),
            "3c3833ad6566dab3134c087cb39280220ea5ea23954100a449e07b9c440a8384"
        );
        assert_eq!(
            hex_encode(cache_key(&id, &iid).as_bytes()),
            "c398028d6d4f1da4f0abb2317760096ff7fd4c52f8fdf8816902c31a8bb0afb1"
        );
        assert_eq!(
            hex_encode(&use_name(&id, &hash)),
            "fb4dcfbacfa0608237e52e5c4f469a72fd71efe21580719626e7c9fb1c348d03"
        );
    }

    #[test]
    fn masked_input_id_keeps_local_and_drops_unread_depth() {
        let control = vs_control();
        let hash = code_hash(Stage::Vertex as u32, &control, &[0u8; 0x40], &[], None);
        let mut answers = Answers::default();
        answers.tex[0] = TextureAnswer {
            shape: Some(TextureShape::Tex2d),
            sample: SampleClass::Sint,
        };
        answers.attr_type[1] = ScalarType::Uint;
        answers.local = [8, 9, 1];
        answers.shared_bytes = 128;
        answers.depth_minus_w = 1;
        assert_eq!(
            hex_encode(provisional_key(&identity(), &hash, &answers).as_bytes()),
            "ef4fa65924fed785e3fd5c90b68bd5f6ebb9e92935c5e7c8477f7ff66741126b"
        );
        let masked = mask_answers(
            &answers,
            &UseMask {
                slots: 0,
                attrs: 1 << 1,
                fouts: 0,
            },
        );
        assert_eq!(masked.depth_minus_w, 0);
        assert_eq!(masked.local, [8, 9, 1]);
        assert_eq!(masked.tex[0].to_byte(), 0);
        assert_eq!(masked.attr_type[1], ScalarType::Uint);
        assert_eq!(
            hex_encode(input_id(&hash, &masked).as_bytes()),
            "f22f7cf37f6961c9ac092e90ca21727d1a73eaaebbffbd3d73dede3f0bcb9581"
        );
    }

    #[test]
    fn geometry_suffix_and_host_folds_match_the_c_layout() {
        let mut control = vec![0u8; CONTROL_BYTES];
        control[0x700..0x704].copy_from_slice(&0x90u32.to_le_bytes());
        control[0x704..0x708].copy_from_slice(&0x90u32.to_le_bytes());
        let hash = code_hash(
            Stage::Geometry as u32,
            &control,
            &[0u8; 0x90],
            &[],
            Some((1, 4)),
        );
        assert_eq!(
            hex_encode(&hash),
            "3c3eee18868efe5b65ca10f034bd52cbdf1920e4c3883fbfca50a22792559196"
        );
        let mut id = identity();
        fold_host(
            &mut id,
            &HostCaps {
                float64: false,
                storage_align: 16,
                subgroup: SubgroupSizes {
                    vertex: 32,
                    fragment: 32,
                    compute: 64,
                },
                gather_bits: 3,
            },
        );
        assert_eq!(
            hex_encode(&id),
            "da7aefed1ef3740b3368e5c4ea20f9c284d882ba6816cfa64183fc16c4db4ed6"
        );
        let mut geo = identity();
        fold_tag(&mut geo, b"TKHG", 64);
        assert_eq!(
            hex_encode(&geo),
            "2229f5ecf7089395523c94744c6ab1197e4033f57abd1bf243f3b60174c9d915"
        );
        let mut matrix = identity();
        fold_tag(&mut matrix, b"TKHM", 4096);
        assert_eq!(
            hex_encode(&matrix),
            "9f675f2c9df5bbdc5cf090de876115ea0ef45a1e12de30f0a5737916c4c24eb9"
        );
    }
}
