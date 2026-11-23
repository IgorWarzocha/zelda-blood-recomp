use cpu::Fop;

/// Exceptional lanes use the original Rust semantics with explicit values.
/// The recipe is a compiler-owned operation discriminant, not an opcode.
pub fn fp_value(fpcr: u64, recipe: u32, a: u128, b: u128, c: u128) -> u128 {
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
    result
}
