//! Value-only cold lane evaluation, borrowing the lifter's original slot.
use cpu::{Estimate, Fop};
use std::mem::MaybeUninit;

pub(crate) const INT_CAST: u32 = 0x80;
pub(crate) const FP_ESTIMATE_BASE: u32 = 16;
const RECPE: u32 = FP_ESTIMATE_BASE + Estimate::Recpe as u32;
const RSQRTE: u32 = FP_ESTIMATE_BASE + Estimate::Rsqrte as u32;
const RECPX: u32 = FP_ESTIMATE_BASE + Estimate::Recpx as u32;
pub const FP_VALUE_OPERANDS: usize = 3;
pub const FP_VALUE_OUTPUT: usize = 2 * FP_VALUE_OPERANDS;
pub const FP_VALUE_WORDS: usize = FP_VALUE_OUTPUT + 2;

/// Slot ABI v2. Unused operand unions and the initial result need not be
/// initialized. The result owns only the last two words of the slot.
#[repr(C)]
pub struct FpValueSlot {
    inputs: [MaybeUninit<[u64; 2]>; FP_VALUE_OPERANDS],
    output: MaybeUninit<[u64; 2]>,
}

const _: () = {
    assert!(size_of::<FpValueSlot>() == FP_VALUE_WORDS * 8);
    assert!(std::mem::offset_of!(FpValueSlot, output) == FP_VALUE_OUTPUT * 8);
};

/// Evaluate a checked compiler recipe on its active inputs, in lane order.
///
/// # Safety
/// The slot is exclusively borrowed for this call. Its active operands
/// (but not unused operands or output) contain the original initialized bits.
pub unsafe extern "C" fn fp_value(fpcr: u64, recipe: u32, slot: *mut FpValueSlot) {
    let slot = unsafe { &mut *slot };
    let result = if recipe & INT_CAST != 0 {
        let input = unsafe { slot.inputs[0].assume_init() };
        int_cast(fpcr, recipe, input)
    } else {
        let code = recipe & 0xff;
        let wide = recipe & 0x100 != 0;
        let lanes = recipe >> 9;
        assert!((1..=if wide { 2 } else { 4 }).contains(&lanes));
        eval(fpcr, slot, code, wide, lanes)
    };
    slot.output.write(result);
}

fn eval(fpcr: u64, slot: &FpValueSlot, code: u32, wide: bool, lanes: u32) -> [u64; 2] {
    let (op, operands) = match code {
        0 => (Fop::Add, 2),
        1 => (Fop::Sub, 2),
        2 => (Fop::Mul, 2),
        3 => (Fop::Mulx, 2),
        4 => (Fop::Nmul, 2),
        5 => (Fop::Div, 2),
        6 => (Fop::Abd, 2),
        7 => (Fop::Sqrt, 1),
        8 => (Fop::Madd, 3),
        9 => (Fop::Recps, 2),
        10 => (Fop::Rsqrts, 2),
        11 => (Fop::Max, 2),
        12 => (Fop::Min, 2),
        13 => (Fop::Maxnm, 2),
        14 => (Fop::Minnm, 2),
        RECPE | RSQRTE | RECPX => {
            let kind = match code {
                RECPE => Estimate::Recpe,
                RSQRTE => Estimate::Rsqrte,
                _ => Estimate::Recpx,
            };
            let input = unsafe { slot.inputs[0].assume_init_ref() };
            return eval_estimate(fpcr, kind, input, wide, lanes);
        }
        _ => std::process::abort(),
    };
    let zero = [0; 2];
    let input = |index: usize| {
        if index < operands {
            // The emitter writes just the prefix consumed by this recipe.
            unsafe { slot.inputs[index].assume_init_ref() }
        } else {
            &zero
        }
    };
    let [a, b, c] = [input(0), input(1), input(2)];
    if wide {
        let evaluate = |i| {
            let value = |operand: &[u64; 2]| f64::from_bits(operand[i]);
            cpu::op_d_fpcr(fpcr, op, value(a), value(b), value(c)).to_bits()
        };
        [evaluate(0), if lanes == 2 { evaluate(1) } else { 0 }]
    } else {
        pack_singles(lanes, |word, shift| {
            let value = |operand: &[u64; 2]| f32::from_bits((operand[word] >> shift) as u32);
            cpu::op_s_fpcr(fpcr, op, value(a), value(b), value(c)).to_bits()
        })
    }
}

fn eval_estimate(fpcr: u64, kind: Estimate, input: &[u64; 2], wide: bool, lanes: u32) -> [u64; 2] {
    if wide {
        let value = |i| cpu::estimate_d_fpcr(fpcr, f64::from_bits(input[i]), kind).to_bits();
        [value(0), if lanes == 2 { value(1) } else { 0 }]
    } else {
        pack_singles(lanes, |word, shift| {
            let x = f32::from_bits((input[word] >> shift) as u32);
            cpu::estimate_s_fpcr(fpcr, x, kind).to_bits()
        })
    }
}

fn pack_singles(lanes: u32, mut evaluate: impl FnMut(usize, u32) -> u32) -> [u64; 2] {
    let mut result = [0; 2];
    for (word, pack) in result
        .iter_mut()
        .enumerate()
        .take(lanes.div_ceil(2) as usize)
    {
        *pack = u64::from(evaluate(word, 0));
        if 2 * word + 1 < lanes as usize {
            *pack |= u64::from(evaluate(word, 32)) << 32;
        }
    }
    result
}

fn int_cast(fpcr: u64, recipe: u32, input: [u64; 2]) -> [u64; 2] {
    let u = recipe & 0x20 != 0;
    let source = if recipe & 0x10 != 0 { 64 } else { 32 };
    let wide = recipe & 0x100 != 0;
    let lanes = (recipe >> 9) & 7;
    let fraction = recipe >> 12;
    assert!(
        fraction <= source
            && (1..=if wide { 2 } else { 4 }).contains(&lanes)
            && (lanes == 1 || source == if wide { 64 } else { 32 })
    );
    if wide {
        let evaluate =
            |i| cpu::fromint_d_fpcr(fpcr, input[i], source as i32, u, fraction).to_bits();
        [evaluate(0), if lanes == 2 { evaluate(1) } else { 0 }]
    } else {
        pack_singles(lanes, |word, shift| {
            cpu::fromint_s_fpcr(fpcr, input[word] >> shift, source as i32, u, fraction).to_bits()
        })
    }
}
