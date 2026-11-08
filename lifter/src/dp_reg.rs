//! Data-processing (register).

use std::collections::BTreeSet;

use crate::bits::bits;
use crate::gpr::{cond_expr, extend_expr, r, set_reg, shift_expr, w, x, xs};
use crate::insn::{AsmInsn, GuestGpr};
use crate::simd;
use crate::{Insn, SimdLowering, Unsupported};

pub(crate) fn dp_reg(word: u32, simd: SimdLowering) -> Result<Insn, Unsupported> {
    let sf = bits(word, 31, 1);
    let rd = bits(word, 0, 5);
    let rn = bits(word, 5, 5);
    let rm = bits(word, 16, 5);
    if (word & 0xffe0_fc00) == 0x9ac0_3000 {
        let expr = format!("rt_pacga({}, {})", x(rn), xs(rm));
        return Ok(Insn::op(set_reg(1, rd, &expr, false)));
    }
    let size = if sf == 0 { 32 } else { 64 };
    if bits(word, 28, 1) == 0 {
        return if bits(word, 24, 4) == 0b1010 {
            logical(word, sf, size, rd, rn, rm)
        } else if bits(word, 24, 4) == 0b1011 {
            add_sub(word, sf, size, rd, rn, rm)
        } else {
            Err(Unsupported::new(format!("dp_reg {word:08x}")))
        };
    }
    let op2 = bits(word, 21, 4);
    if bits(word, 24, 4) == 0b1011 {
        return three(word, sf, rd, rn, rm);
    }
    if op2 == 0 {
        let (op, s) = (bits(word, 30, 1), bits(word, 29, 1));
        let name = format!(
            "{}{}{size}",
            if op == 0 { "adc" } else { "sbc" },
            if s == 0 { "" } else { "s" }
        );
        let expr = format!("{name}(c, {}, {})", r(sf, rn, false), r(sf, rm, false));
        return Ok(Insn::op(set_reg(sf, rd, &expr, false)));
    }
    if op2 == 2 {
        return ccmp(word, sf, rn, rm);
    }
    if op2 == 4 {
        return csel(word, sf, size, rd, rn, rm);
    }
    if op2 == 6 {
        return data2(word, sf, size, rd, rn, rm, simd);
    }
    Err(Unsupported::new(format!("dp_reg {word:08x}")))
}

fn logical(word: u32, sf: u32, size: u32, rd: u32, rn: u32, rm: u32) -> Result<Insn, Unsupported> {
    let opc = bits(word, 29, 2);
    let sh = bits(word, 22, 2);
    let n = bits(word, 21, 1);
    let amt = bits(word, 10, 6);
    if sf == 0 && amt >= 32 {
        return Err(Unsupported::new("logical shift amount"));
    }
    let mut b = shift_expr(sf, &r(sf, rm, false), sh, amt);
    if n != 0 {
        b = format!("(uint{size}_t)~{b}");
    }
    let a = r(sf, rn, false);
    let expr = match opc {
        0 | 3 => format!("{a} & {b}"),
        1 => format!("{a} | {b}"),
        _ => format!("{a} ^ {b}"),
    };
    if opc == 3 {
        Ok(Insn::op(set_reg(
            sf,
            rd,
            &format!("logic{size}(c, (uint{size}_t)({expr}))"),
            false,
        )))
    } else {
        Ok(Insn::op(set_reg(sf, rd, &expr, false)))
    }
}

fn add_sub(word: u32, sf: u32, size: u32, rd: u32, rn: u32, rm: u32) -> Result<Insn, Unsupported> {
    let (op, s) = (bits(word, 30, 1), bits(word, 29, 1));
    let (a, b, sp_ok) = if bits(word, 21, 1) == 0 {
        let (sh, amt) = (bits(word, 22, 2), bits(word, 10, 6));
        if sh == 3 {
            return Err(Unsupported::new("add shift ror"));
        }
        (
            r(sf, rn, false),
            shift_expr(sf, &r(sf, rm, false), sh, amt),
            false,
        )
    } else {
        if bits(word, 22, 2) != 0 {
            return Err(Unsupported::new("add ext opt"));
        }
        let (option, amt) = (bits(word, 13, 3), bits(word, 10, 3));
        let mut b = extend_expr(rm, option, amt);
        if sf == 0 {
            b = format!("(uint32_t)({b})");
        }
        (r(sf, rn, true), b, s == 0)
    };
    if s != 0 {
        let name = format!("{}{size}", if op == 0 { "adds" } else { "subs" });
        let expr = format!("{name}(c, {a}, (uint{size}_t)({b}))");
        return Ok(Insn::op(set_reg(sf, rd, &expr, false)));
    }
    let expr = format!("{a} {} {b}", if op == 0 { "+" } else { "-" });
    Ok(Insn::op(set_reg(sf, rd, &expr, sp_ok)))
}

fn three(word: u32, sf: u32, rd: u32, rn: u32, rm: u32) -> Result<Insn, Unsupported> {
    let op54 = bits(word, 29, 2);
    let op31 = bits(word, 21, 3);
    let o0 = bits(word, 15, 1);
    let ra = bits(word, 10, 5);
    if op54 != 0 {
        return Err(Unsupported::new("dp3 op54"));
    }
    let sign = if o0 == 0 { "+" } else { "-" };
    let expr = match op31 {
        0 => format!(
            "{} {sign} {} * {}",
            r(sf, ra, false),
            r(sf, rn, false),
            r(sf, rm, false)
        ),
        1 => format!(
            "{} {sign} (uint64_t)((int64_t)(int32_t){} * (int64_t)(int32_t){})",
            x(ra),
            w(rn),
            w(rm)
        ),
        5 => format!("{} {sign} (uint64_t){} * (uint64_t){}", x(ra), w(rn), w(rm)),
        2 => format!(
            "(uint64_t)(((__int128)(int64_t){} * (__int128)(int64_t){}) >> 64)",
            x(rn),
            x(rm)
        ),
        6 => format!(
            "(uint64_t)(((unsigned __int128){} * {}) >> 64)",
            x(rn),
            x(rm)
        ),
        _ => return Err(Unsupported::new("dp3")),
    };
    let dst_sf = if op31 == 0 { sf } else { 1 };
    Ok(Insn::op(set_reg(dst_sf, rd, &expr, false)))
}

fn ccmp(word: u32, sf: u32, rn: u32, rm: u32) -> Result<Insn, Unsupported> {
    let op = bits(word, 30, 1);
    let imm_form = bits(word, 11, 1);
    let cond = bits(word, 12, 4);
    let nzcv = bits(word, 0, 4);
    let b = if imm_form == 0 {
        r(sf, rm, false)
    } else {
        crate::bits::hx(rm as u64)
    };
    let name = format!(
        "{}{}",
        if op == 0 { "adds" } else { "subs" },
        if sf == 0 { 32 } else { 64 }
    );
    let code = format!(
        "if ({}) (void){name}(c, {}, {b}); else c->nzcv = {};",
        cond_expr(cond),
        r(sf, rn, false),
        crate::bits::hx((nzcv as u64) << 28)
    );
    Ok(Insn::op(code))
}

fn csel(word: u32, sf: u32, size: u32, rd: u32, rn: u32, rm: u32) -> Result<Insn, Unsupported> {
    let op = bits(word, 30, 1);
    let o2 = bits(word, 10, 2);
    let cond = bits(word, 12, 4);
    let b = r(sf, rm, false);
    let alt = match (op, o2) {
        (0, 0) => b,
        (0, 1) => format!("{b} + 1"),
        (1, 0) => format!("~{b}"),
        (1, 1) => format!("-{b}"),
        _ => return Err(Unsupported::new("csel variant")),
    };
    let expr = format!(
        "({}) ? {} : (uint{size}_t)({alt})",
        cond_expr(cond),
        r(sf, rn, false)
    );
    Ok(Insn::op(set_reg(sf, rd, &expr, false)))
}

fn data2(
    word: u32,
    sf: u32,
    size: u32,
    rd: u32,
    rn: u32,
    rm: u32,
    simd: SimdLowering,
) -> Result<Insn, Unsupported> {
    let opcode = bits(word, 10, 6);
    if bits(word, 30, 1) != 0 {
        if bits(word, 16, 5) == 1 && sf != 0 && opcode <= 17 {
            return Ok(Insn::op("/* pac */".to_string()));
        }
        if bits(word, 16, 5) != 0 {
            return Err(Unsupported::new("dp1 opcode2"));
        }
        let a = r(sf, rn, false);
        let expr = match opcode {
            0 => Some(format!("rbit{size}({a})")),
            1 => Some(format!("rev16_{size}({a})")),
            2 if sf == 0 => Some(format!("__builtin_bswap32({a})")),
            2 => Some(format!("rev32_64({a})")),
            3 if sf != 0 => Some(format!("__builtin_bswap64({a})")),
            4 => Some(format!("clz{size}({a})")),
            5 => Some(format!("cls{size}({a})")),
            _ => None,
        };
        let Some(expr) = expr else {
            return Err(Unsupported::new("dp1"));
        };
        return Ok(Insn::op(set_reg(sf, rd, &expr, false)));
    }
    if (16..=23).contains(&opcode) {
        if simd == SimdLowering::C {
            return Ok(Insn::op(simd::crc(word)?));
        }
        let gprs: Vec<(u8, GuestGpr)> = [(0u8, rd), (5, rn), (16, rm)]
            .into_iter()
            .filter(|(_, reg)| *reg != 31)
            .map(|(pos, reg)| (pos, GuestGpr::X(reg as u8)))
            .collect();
        return Ok(Insn::Asm(AsmInsn::new(
            word,
            BTreeSet::new(),
            gprs,
            false,
            Vec::new(),
        )));
    }
    let (a, b) = (r(sf, rn, false), r(sf, rm, false));
    let expr = match opcode {
        2 => format!("udiv{size}({a}, {b})"),
        3 => format!("sdiv{size}({a}, {b})"),
        8 => format!("{a} << ({b} & {})", size - 1),
        9 => format!("{a} >> ({b} & {})", size - 1),
        10 => format!("(uint{size}_t)((int{size}_t){a} >> ({b} & {}))", size - 1),
        11 => format!("ROR{size}({a}, {b} & {})", size - 1),
        _ => return Err(Unsupported::new("dp2")),
    };
    Ok(Insn::op(set_reg(sf, rd, &expr, false)))
}
