use cpu::Fop;

pub(crate) const INT_CAST: u32 = 0x80;

pub const FP_VALUE_OPERANDS: usize = 3;
pub const FP_VALUE_OUTPUT: usize = 2 * FP_VALUE_OPERANDS;
pub const FP_VALUE_WORDS: usize = FP_VALUE_OUTPUT + 2;

/// Exceptional lanes use the original Rust semantics with explicit values.
/// The recipe is a compiler-owned operation discriminant, not an opcode.
pub fn fp_value(fpcr: u64, recipe: u32, input: [[u64; 2]; FP_VALUE_OPERANDS]) -> [u64; 2] {
    let [a, b, c] = input.map(|[lo, hi]| u128::from(lo) | (u128::from(hi) << 64));
    if recipe & INT_CAST != 0 {
        return int_cast(fpcr, recipe, a);
    }
    let op = match recipe & 0xff {
        0 => Fop::Add,
        1 => Fop::Sub,
        2 => Fop::Mul,
        3 => Fop::Mulx,
        4 => Fop::Nmul,
        5 => Fop::Div,
        6 => Fop::Abd,
        7 => Fop::Sqrt,
        8 => Fop::Madd,
        11 => Fop::Max,
        12 => Fop::Min,
        13 => Fop::Maxnm,
        14 => Fop::Minnm,
        _ => std::process::abort(),
    };
    let wide = recipe & 0x100 != 0;
    let lanes = recipe >> 9;
    assert!((1..=if wide { 2 } else { 4 }).contains(&lanes));
    let mut result = 0u128;
    for i in 0..lanes {
        let shift = i * if wide { 64 } else { 32 };
        let bits: u64 = if wide {
            let fp = |bits| f64::from_bits((bits >> shift) as u64);
            cpu::op_d_fpcr(fpcr, op, fp(a), fp(b), fp(c)).to_bits()
        } else {
            let fp = |bits| f32::from_bits((bits >> shift) as u32);
            cpu::op_s_fpcr(fpcr, op, fp(a), fp(b), fp(c))
                .to_bits()
                .into()
        };
        result |= u128::from(bits) << shift;
    }
    [result as u64, (result >> 64) as u64]
}

fn int_cast(fpcr: u64, recipe: u32, input: u128) -> [u64; 2] {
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
    let mut output = 0u128;
    for lane in 0..lanes {
        let value = (input >> (lane * source)) as u64;
        let bits = if wide {
            cpu::fromint_d_fpcr(fpcr, value, source as i32, u, fraction).to_bits()
        } else {
            u64::from(cpu::fromint_s_fpcr(fpcr, value, source as i32, u, fraction).to_bits())
        };
        output |= u128::from(bits) << (lane * if wide { 64 } else { 32 });
    }
    [output as u64, (output >> 64) as u64]
}
