//! Packed answer bytes for input ids, provisional keys, and stored `.in` files.

use super::{ANSWERS_PACKED, GS_ANS_PACKED, LEGACY_ANS_SIZE};
use crate::types::{Answers, ScalarType, TextureAnswer};

pub(crate) fn pack_answers(answers: &Answers) -> [u8; ANSWERS_PACKED] {
    let mut out = [0u8; ANSWERS_PACKED];
    for i in 0..32 {
        out[i] = answers.tex[i].to_byte();
        out[32 + i] = answers.img_type[i];
        out[64 + i] = answers.img_format[i];
        out[96 + i] = answers.attr_type[i] as u8;
    }
    for i in 0..8 {
        out[128 + i] = answers.frag_out_type[i] as u8;
    }
    for i in 0..3 {
        let bytes = answers.local[i].to_le_bytes();
        out[136 + i * 2] = bytes[0];
        out[137 + i * 2] = bytes[1];
    }
    out[142..146].copy_from_slice(&answers.shared_bytes.to_le_bytes());
    out[146] = answers.depth_minus_w;
    out
}

/// Legacy `.in` answers: the 147-byte hash layout with the two pad bytes the C ABI had
/// before `shared_bytes` and three after `depth_minus_w`.
pub(crate) fn pack_legacy_answers(answers: &Answers) -> [u8; LEGACY_ANS_SIZE] {
    let packed = pack_answers(answers);
    let mut out = [0u8; LEGACY_ANS_SIZE];
    out[..142].copy_from_slice(&packed[..142]);
    out[144..148].copy_from_slice(&packed[142..146]);
    out[148] = packed[146];
    out
}

pub(crate) fn pack_geometry_answers(answers: &Answers) -> [u8; GS_ANS_PACKED] {
    let packed = pack_answers(answers);
    let mut out = [0u8; GS_ANS_PACKED];
    out[..ANSWERS_PACKED].copy_from_slice(&packed);
    out[ANSWERS_PACKED] = answers.geometry_input as u8;
    out
}

pub(crate) fn unpack_answers(packed: &[u8]) -> Option<Answers> {
    if packed.len() < ANSWERS_PACKED {
        return None;
    }
    let mut answers = Answers::default();
    for i in 0..32 {
        answers.tex[i] = TextureAnswer::try_from(packed[i]).ok()?;
        answers.img_type[i] = packed[32 + i];
        answers.img_format[i] = packed[64 + i];
        answers.attr_type[i] = scalar(packed[96 + i])?;
    }
    for i in 0..8 {
        answers.frag_out_type[i] = scalar(packed[128 + i])?;
    }
    for i in 0..3 {
        answers.local[i] = u16::from_le_bytes([packed[136 + i * 2], packed[137 + i * 2]]);
    }
    answers.shared_bytes = u32::from_le_bytes([packed[142], packed[143], packed[144], packed[145]]);
    answers.depth_minus_w = packed[146];
    Some(answers)
}

pub(crate) fn unpack_legacy_answers(stored: &[u8]) -> Option<Answers> {
    if stored.len() < LEGACY_ANS_SIZE {
        return None;
    }
    let mut packed = [0u8; ANSWERS_PACKED];
    packed[..142].copy_from_slice(&stored[..142]);
    packed[142..146].copy_from_slice(&stored[144..148]);
    packed[146] = stored[148];
    unpack_answers(&packed)
}

pub(crate) fn unpack_geometry_answers(stored: &[u8]) -> Option<Answers> {
    if stored.len() < GS_ANS_PACKED {
        return None;
    }
    let mut answers = unpack_answers(&stored[..ANSWERS_PACKED])?;
    answers.geometry_input = geometry_input(stored[ANSWERS_PACKED])?;
    Some(answers)
}

fn scalar(byte: u8) -> Option<ScalarType> {
    match byte {
        0 => Some(ScalarType::Float),
        1 => Some(ScalarType::Sint),
        2 => Some(ScalarType::Uint),
        _ => None,
    }
}

fn geometry_input(byte: u8) -> Option<crate::types::GeometryInput> {
    use crate::types::GeometryInput::{
        Lines, LinesAdjacency, None, Points, Triangles, TrianglesAdjacency,
    };
    Some(match byte {
        0 => None,
        1 => Points,
        2 => Lines,
        3 => LinesAdjacency,
        4 => Triangles,
        5 => TrianglesAdjacency,
        _ => return Option::None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::GeometryInput;

    #[test]
    fn legacy_answers_round_trip_through_the_abi_padding() {
        let mut answers = Answers::default();
        answers.shared_bytes = 0x1122_3344;
        answers.depth_minus_w = 7;
        answers.local = [1, 2, 3];
        answers.geometry_input = GeometryInput::Triangles;
        let legacy = pack_legacy_answers(&answers);
        assert_eq!(legacy[142], 0);
        assert_eq!(legacy[143], 0);
        assert_eq!(
            unpack_legacy_answers(&legacy).unwrap().shared_bytes,
            0x1122_3344
        );
        assert_eq!(unpack_legacy_answers(&legacy).unwrap().depth_minus_w, 7);
        let stored = pack_geometry_answers(&answers);
        assert_eq!(stored[147], GeometryInput::Triangles as u8);
        assert_eq!(
            unpack_geometry_answers(&stored).unwrap().geometry_input,
            GeometryInput::Triangles
        );
    }
}
