//! Typed instruction callouts for the native compiler. No guest control flow
//! or runtime callback occurs inside a callout.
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
#[cfg(feature = "native")]
pub(crate) use fp_value::FP_ESTIMATE_BASE;
pub use fp_value::{FP_VALUE_OPERANDS, FP_VALUE_OUTPUT, FP_VALUE_WORDS, FpValueSlot, fp_value};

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

#[cfg(feature = "native")]
pub(crate) fn operation(word: u32) -> Option<Operation> {
    if exclusive::decode(word).is_some() {
        return Some(Operation::Exclusive);
    }
    if crypto::decode(word).is_some() {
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

/// Execute a single compiled instruction. Unknown IDs and invalid operands
/// are corrupt compiler products, not guest architectural undefined traps.
///
/// # Safety
///
/// The CPU is live and exclusively held by its executing guest continuation.
/// Instruction words are admitted by this compiler against the same helper ABI.
pub unsafe extern "C" fn guest_cpu_op(cpu: *mut cpu::Cpu, operation: u32, word: u32) {
    let cpu = unsafe { &mut *cpu };
    match operation {
        op if op == Operation::ScalarFp as u32 => {
            let Some(kind) = float::decode(word) else {
                std::process::abort()
            };
            float::execute(cpu, word, kind);
        }
        op if op == Operation::VectorCopy as u32 => {
            let Some(kind) = vector_copy::decode(word) else {
                std::process::abort()
            };
            vector_copy::execute(cpu, word, kind);
        }
        op if op == Operation::VectorMemory as u32 => {
            let Some(kind) = vector_memory::decode(word) else {
                std::process::abort()
            };
            unsafe { vector_memory::execute(cpu, word, kind) };
        }
        op if op == Operation::VectorFp as u32 => {
            let Some(kind) = vector_fp::decode(word) else {
                std::process::abort()
            };
            vector_fp::execute(cpu, word, kind);
        }
        op if op == Operation::VectorFpMisc as u32 => {
            let Some(kind) = vector_fp_misc::decode(word) else {
                std::process::abort()
            };
            vector_fp_misc::execute(cpu, word, kind);
        }
        op if op == Operation::VectorInt as u32 => {
            let Some(kind) = vector_int::decode(word) else {
                std::process::abort()
            };
            vector_int::execute(cpu, word, kind);
        }
        op if op == Operation::VectorIntMisc as u32 => {
            let Some(kind) = vector_int_misc::decode(word) else {
                std::process::abort()
            };
            vector_int_misc::execute(cpu, word, kind);
        }
        op if op == Operation::VectorShift as u32 => {
            let Some(kind) = vector_shift::decode(word) else {
                std::process::abort()
            };
            vector_shift::execute(cpu, word, kind);
        }
        op if op == Operation::Exclusive as u32 => {
            let Some(kind) = exclusive::decode(word) else {
                std::process::abort()
            };
            unsafe { exclusive::execute(cpu, word, kind) };
        }
        op if op == Operation::Crypto as u32 => {
            let Some(kind) = crypto::decode(word) else {
                std::process::abort()
            };
            crypto::execute(cpu, word, kind);
        }
        _ => std::process::abort(),
    }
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

fn gpr(cpu: &cpu::Cpu, n: usize) -> u64 {
    if n == 31 { 0 } else { cpu.x[n] }
}

fn base(cpu: &cpu::Cpu, n: usize) -> u64 {
    if n == 31 { cpu.sp } else { cpu.x[n] }
}

fn put_base(cpu: &mut cpu::Cpu, n: usize, value: u64) {
    if n == 31 {
        cpu.sp = value
    } else {
        cpu.x[n] = value
    }
}

fn put_gpr(cpu: &mut cpu::Cpu, d: usize, wide: bool, value: u64) {
    if d != 31 {
        cpu.x[d] = if wide { value } else { u64::from(value as u32) };
    }
}
