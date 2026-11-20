//! Integer loads and stores.

use crate::bits::{bits, hx, sext};
use crate::gpr::{extend_expr, set_reg, w, x, xs};
use crate::{Insn, Unsupported};

use crate::ldst_excl::{atomic, exclusive};

pub(crate) fn ldst(word: u32, pc: u64) -> Result<Insn, Unsupported> {
    if bits(word, 24, 6) == 0b001000 {
        return exclusive(word);
    }
    if bits(word, 27, 3) == 0b011 && bits(word, 24, 2) == 0 {
        return literal(word, pc);
    }
    if bits(word, 27, 3) == 0b101 {
        return pair(word);
    }
    if bits(word, 27, 3) == 0b111 {
        return reg(word);
    }
    if (word & 0xffe0_0000) == 0xd920_0000 && bits(word, 10, 2) != 0 {
        return stg(word);
    }
    Err(Unsupported::new(format!("ldst {word:08x}")))
}

fn stg(word: u32) -> Result<Insn, Unsupported> {
    let (mode, rn) = (bits(word, 10, 2), bits(word, 5, 5));
    if mode == 2 {
        return Ok(Insn::op("/* stg */".to_string()));
    }
    let off = (sext(bits(word, 12, 9), 9) << 4) as u64;
    let dst = if rn == 31 { "c->sp" } else { "c->x" };
    let code = if rn == 31 {
        format!("{dst} = {} + {}; /* stg */", xs(rn), hx(off))
    } else {
        format!("c->x[{rn}] = {} + {}; /* stg */", xs(rn), hx(off))
    };
    Ok(Insn::op(code))
}

fn literal(word: u32, pc: u64) -> Result<Insn, Unsupported> {
    let opc = bits(word, 30, 2);
    let rt = bits(word, 0, 5);
    let addr = hx(pc.wrapping_add((sext(bits(word, 5, 19), 19) * 4) as u64));
    let code = match opc {
        0 => set_reg(0, rt, &format!("LD32({addr})"), false),
        1 => set_reg(1, rt, &format!("LD64({addr})"), false),
        2 => set_reg(1, rt, &format!("(int64_t)(int32_t)LD32({addr})"), false),
        _ => "/* prfm */".to_string(),
    };
    Ok(Insn::op(code))
}

fn pair(word: u32) -> Result<Insn, Unsupported> {
    let opc = bits(word, 30, 2);
    let mode = bits(word, 23, 2);
    let l = bits(word, 22, 1);
    let imm7 = sext(bits(word, 15, 7), 7);
    let rt2 = bits(word, 10, 5);
    let rn = bits(word, 5, 5);
    let rt = bits(word, 0, 5);
    if opc == 3 {
        return Err(Unsupported::new("pair opc 3"));
    }
    let scale: i64 = if opc == 2 { 3 } else { 2 };
    let off = imm7 << scale;
    let base = xs(rn);
    let post = mode == 1;
    let wb = mode == 1 || mode == 3;
    let ea = if post {
        base.clone()
    } else {
        signed_sum(&base, off)
    };
    let mut lines = vec![format!("uint64_t ea = {ea};")];
    if l != 0 {
        lines.push(match opc {
            2 => "uint64_t a = LD64(ea), b = LD64(ea + 8);".to_string(),
            1 => "uint64_t a = (int64_t)(int32_t)LD32(ea), b = (int64_t)(int32_t)LD32(ea + 4);"
                .to_string(),
            _ => "uint64_t a = LD32(ea), b = LD32(ea + 4);".to_string(),
        });
    } else if opc == 2 && rn != 31 && rt == 31 && rt2 == 31 {
        lines.push("rt_zero_pair(c, ea);".to_string());
    } else if opc == 2 {
        lines.push(format!("ST64(ea, {}); ST64(ea + 8, {});", x(rt), x(rt2)));
    } else {
        lines.push(format!("ST32(ea, {}); ST32(ea + 4, {});", w(rt), w(rt2)));
    }
    if wb {
        let dst = gpr_dst(rn);
        if post {
            lines.push(format!("{dst} = {};", signed_sum("ea", off)));
        } else {
            lines.push(format!("{dst} = ea;"));
        }
    }
    if l != 0 {
        lines.push(set_reg(1, rt, "a", false));
        lines.push(set_reg(1, rt2, "b", false));
    }
    Ok(Insn::op(block(&lines)))
}

fn reg(word: u32) -> Result<Insn, Unsupported> {
    let size = bits(word, 30, 2);
    let opc = bits(word, 22, 2);
    let rn = bits(word, 5, 5);
    let rt = bits(word, 0, 5);
    let base = xs(rn);
    let (ea, wb) = if bits(word, 24, 2) == 1 {
        (
            format!("{base} + {}", hx((bits(word, 10, 12) as u64) << size)),
            None,
        )
    } else {
        let kind = bits(word, 10, 2);
        if bits(word, 21, 1) != 0 {
            if kind == 0 {
                return atomic(word);
            }
            if kind != 2 {
                return Err(Unsupported::new("ldst reg pac"));
            }
            let rm = bits(word, 16, 5);
            let option = bits(word, 13, 3);
            let s = bits(word, 12, 1);
            if !matches!(option, 2 | 3 | 6 | 7) {
                return Err(Unsupported::new("ldst reg option"));
            }
            let amount = if s == 0 { 0 } else { size };
            (
                format!("{base} + {}", extend_expr(rm, option, amount)),
                None,
            )
        } else {
            let imm9 = sext(bits(word, 12, 9), 9);
            match kind {
                0 | 2 => (signed_sum(&base, imm9), None),
                1 => (base.clone(), Some(signed_sum(&base, imm9))),
                _ => (signed_sum(&base, imm9), Some("ea".to_string())),
            }
        }
    };
    let nbits = 8 << size;
    let (mut parts, load) = if opc == 0 {
        let src = if size == 3 { x(rt) } else { w(rt) };
        (vec![format!("ST{nbits}(ea, {src});")], None)
    } else if opc == 1 {
        (
            vec![format!("uint64_t v = LD{nbits}(ea);")],
            Some(set_reg(1, rt, "v", false)),
        )
    } else if size == 3 {
        return Ok(Insn::op("/* prfm */".to_string()));
    } else if size == 2 && opc == 3 {
        return Err(Unsupported::new("ldst size2 opc3"));
    } else {
        let sf = u32::from(opc == 2);
        (
            vec![format!(
                "uint64_t v = (uint64_t)(int64_t)(int{nbits}_t)LD{nbits}(ea);"
            )],
            Some(set_reg(sf, rt, "v", false)),
        )
    };
    parts.insert(0, format!("uint64_t ea = {ea};"));
    if let Some(wb) = wb {
        parts.push(format!("{} = {wb};", gpr_dst(rn)));
    }
    if let Some(load) = load {
        parts.push(load);
    }
    Ok(Insn::op(block(&parts)))
}

fn gpr_dst(rn: u32) -> String {
    if rn == 31 {
        "c->sp".to_string()
    } else {
        format!("c->x[{rn}]")
    }
}

fn signed_sum(base: &str, off: i64) -> String {
    if off >= 0 {
        format!("{base} + {off}")
    } else {
        format!("{base} - {}", -off)
    }
}

fn block(lines: &[String]) -> String {
    format!("{{ {} }}", lines.join(" "))
}
