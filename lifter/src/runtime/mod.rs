//! Typed instruction callout IDs and decoders for the offline native compiler.
//! Runtime execution lives in Blood (`blood/cpu_runtime/`).
mod crypto;
mod exclusive;
pub(crate) mod float;
pub(crate) mod fp_value;
pub(crate) mod vector_copy;
pub(crate) mod vector_fp;
pub(crate) mod vector_fp_misc;
pub(crate) mod vector_int;
pub(crate) mod vector_int_misc;
pub(crate) mod vector_memory;
pub(crate) mod vector_shift;

pub(crate) use fp_value::{FP_ESTIMATE_BASE, FP_VALUE_OUTPUT, FP_VALUE_WORDS};

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    ScalarFp = 1,
    VectorCopy,
    VectorMemory,
    VectorFp,
    VectorFpMisc,
    VectorInt,
    VectorIntMisc,
    VectorShift,
    Exclusive,
    Crypto,
}

pub(crate) fn operation(word: u32) -> Option<Operation> {
    if exclusive::matches(word) {
        return Some(Operation::Exclusive);
    }
    if crypto::matches(word) {
        return Some(Operation::Crypto);
    }
    if word & 0x5e00_0000 == 0x1e00_0000 && float::decode(word).is_some() {
        return Some(Operation::ScalarFp);
    }
    if vector_copy::decode(word).is_some() {
        return Some(Operation::VectorCopy);
    }
    if vector_memory::decode(word).is_some() {
        return Some(Operation::VectorMemory);
    }
    if vector_fp::decode(word).is_some() {
        return Some(Operation::VectorFp);
    }
    if vector_fp_misc::decode(word).is_some() {
        return Some(Operation::VectorFpMisc);
    }
    if vector_int::decode(word).is_some() {
        return Some(Operation::VectorInt);
    }
    if vector_int_misc::decode(word).is_some() {
        return Some(Operation::VectorIntMisc);
    }
    if vector_shift::decode(word).is_some() {
        return Some(Operation::VectorShift);
    }
    None
}

fn simd_scalar(word: u32) -> Option<bool> {
    if word & 0x0e00_0000 != 0x0e00_0000 {
        return None;
    }
    match (word >> 28) & 13 {
        0 | 4 => Some(false),
        5 => Some(true),
        _ => None,
    }
}
