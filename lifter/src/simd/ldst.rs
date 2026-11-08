//! Portable C for FP and AdvSIMD loads and stores.

use crate::bits::{bits, hx, ones, sext};
use crate::gpr::{extend_expr, x, xs};
use crate::Unsupported;

pub(crate) fn ldst(word: u32, pc: u64) -> Result<String, Unsupported> {
    let rt = bits(word, 0, 5);
    if bits(word, 27, 3) == 0b011 && bits(word, 24, 2) == 0 {
        let opc = bits(word, 30, 2);
        if opc == 3 {
            return Err(Unsupported::new("ldr literal opc"));
        }
        let addr = pc.wrapping_add((sext(bits(word, 5, 19), 19) * 4) as u64) & ones(64);
        let op = ["LD32", "LD64", "LD128"][opc as usize];
        return Ok(format!("c->v[{rt}] = {op}({});", hx(addr)));
    }
    if bits(word, 31, 1) == 0 && matches!(bits(word, 24, 6), 0b001100 | 0b001101) {
        return structure(word);
    }
    if bits(word, 27, 3) == 0b101 {
        return pair(word);
    }
    if bits(word, 27, 3) == 0b111 {
        return reg(word);
    }
    Err(Unsupported::new(format!("ldst simd {word:08x}")))
}

fn pair(word: u32) -> Result<String, Unsupported> {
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
    let scale = 2 + opc as i64;
    let off = imm7 << scale;
    let base = xs(rn);
    let post = mode == 1;
    let wb = mode == 1 || mode == 3;
    let ea = if post { base } else { signed(&xs(rn), off) };
    let (ld, st) = match scale {
        2 => ("LD32", "ST32"),
        3 => ("LD64", "ST64"),
        _ => ("LD128", "ST128"),
    };
    let sz = 1i64 << scale;
    let mut lines = vec![format!("uint64_t ea = {ea};")];
    if l != 0 {
        lines.push(format!("u128 a = {ld}(ea), b = {ld}(ea + {sz});"));
        lines.push(format!("c->v[{rt}] = a; c->v[{rt2}] = b;"));
    } else {
        let (v1, v2) = if scale == 4 {
            (format!("c->v[{rt}]"), format!("c->v[{rt2}]"))
        } else {
            let cast = if scale == 2 { "VS32" } else { "VS64" };
            (format!("{cast}({rt})"), format!("{cast}({rt2})"))
        };
        lines.push(format!("{st}(ea, {v1}); {st}(ea + {sz}, {v2});"));
    }
    if wb {
        if post {
            lines.push(format!("{} = {};", dst(rn), signed("ea", off)));
        } else {
            lines.push(format!("{} = ea;", dst(rn)));
        }
    }
    Ok(block(&lines))
}

fn reg(word: u32) -> Result<String, Unsupported> {
    let size = bits(word, 30, 2);
    let opc = bits(word, 22, 2);
    let rn = bits(word, 5, 5);
    let rt = bits(word, 0, 5);
    let scale = if (opc & 2) != 0 {
        if size != 0 {
            return Err(Unsupported::new("ldst simd size"));
        }
        4
    } else {
        size
    };
    let load = (opc & 1) != 0;
    let base = xs(rn);
    let (ea, wb) = ea(word, &base, scale)?;
    let mut parts = vec![format!("uint64_t ea = {ea};")];
    if load {
        let op = ["LD8", "LD16", "LD32", "LD64", "LD128"][scale as usize];
        parts.push(format!("c->v[{rt}] = {op}(ea);"));
    } else {
        let src = ["VS8", "VS16", "VS32", "VS64", "c->v"][scale as usize];
        let src = if scale == 4 {
            format!("c->v[{rt}]")
        } else {
            format!("{src}({rt})")
        };
        let op = ["ST8", "ST16", "ST32", "ST64", "ST128"][scale as usize];
        parts.push(format!("{op}(ea, {src});"));
    }
    if let Some(wb) = wb {
        parts.push(format!("{} = {wb};", dst(rn)));
    }
    Ok(block(&parts))
}

fn ea(word: u32, base: &str, scale: u32) -> Result<(String, Option<String>), Unsupported> {
    if bits(word, 24, 2) == 1 {
        return Ok((
            format!("{base} + {}", hx((bits(word, 10, 12) as u64) << scale)),
            None,
        ));
    }
    if bits(word, 24, 2) != 0 {
        return Err(Unsupported::new("ldst simd"));
    }
    let kind = bits(word, 10, 2);
    if bits(word, 21, 1) != 0 {
        if kind != 2 {
            return Err(Unsupported::new("ldst simd reg kind"));
        }
        let rm = bits(word, 16, 5);
        let option = bits(word, 13, 3);
        let s = bits(word, 12, 1);
        if !matches!(option, 2 | 3 | 6 | 7) {
            return Err(Unsupported::new("ldst simd reg option"));
        }
        let amount = if s == 0 { 0 } else { scale };
        return Ok((
            format!("{base} + {}", extend_expr(rm, option, amount)),
            None,
        ));
    }
    let imm9 = sext(bits(word, 12, 9), 9);
    match kind {
        0 => Ok((signed(base, imm9), None)),
        1 => Ok((base.to_string(), Some(signed(base, imm9)))),
        3 => Ok((signed(base, imm9), Some("ea".to_string()))),
        _ => Err(Unsupported::new("ldst simd unprivileged")),
    }
}

fn structure(word: u32) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let l = bits(word, 22, 1);
    let post = bits(word, 23, 1);
    let rm = bits(word, 16, 5);
    let rn = bits(word, 5, 5);
    let rt = bits(word, 0, 5);
    let sz = bits(word, 10, 2);
    if post == 0 && rm != 0 {
        return Err(Unsupported::new("ldst struct rm"));
    }
    let (total, acc) = if bits(word, 24, 1) == 0 {
        multiple(word, q, l, sz, rt)?
    } else {
        single(word, q, l, sz, rt)?
    };
    let mut parts = vec![format!("uint64_t ea = {};", xs(rn)), acc];
    if post != 0 {
        let step = if rm == 31 {
            format!("ea + {total}")
        } else {
            format!("ea + {}", x(rm))
        };
        parts.push(format!("{} = {step};", dst(rn)));
    }
    Ok(block(&parts))
}

fn multiple(word: u32, q: u32, l: u32, sz: u32, rt: u32) -> Result<(u32, String), Unsupported> {
    if bits(word, 21, 1) != 0 {
        return Err(Unsupported::new("ldst multiple bit21"));
    }
    let opc = bits(word, 12, 4);
    let (selem, rpt) = match opc {
        0 => (4, 1),
        2 => (1, 4),
        4 => (3, 1),
        6 => (1, 3),
        7 => (1, 1),
        8 => (2, 1),
        10 => (1, 2),
        _ => return Err(Unsupported::new("ldst multiple opcode")),
    };
    if sz == 3 && q == 0 && selem > 1 {
        return Err(Unsupported::new("ldst multiple 1d"));
    }
    let total = (8u32 << q) * selem * rpt;
    if selem != 1 {
        let name = if l != 0 { "ldm" } else { "stm" };
        return Ok((
            total,
            format!("sl_{name}(c, {q}, {sz}, {selem}, {rpt}, {rt}, ea);"),
        ));
    }
    let regs: Vec<u32> = (0..rpt).map(|i| (rt + i) % 32).collect();
    let step = if q == 0 { 8 } else { 16 };
    let acc = if l != 0 {
        regs.iter()
            .enumerate()
            .map(|(i, reg)| {
                let op = if q == 0 { "LD64" } else { "LD128" };
                format!("c->v[{reg}] = {op}(ea + {});", i as u32 * step)
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        regs.iter()
            .enumerate()
            .map(|(i, reg)| {
                let (op, src) = if q == 0 {
                    ("ST64", format!("VS64({reg})"))
                } else {
                    ("ST128", format!("c->v[{reg}]"))
                };
                format!("{op}(ea + {}, {src});", i as u32 * step)
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    Ok((total, acc))
}

fn single(word: u32, q: u32, l: u32, sz: u32, rt: u32) -> Result<(u32, String), Unsupported> {
    let opc = bits(word, 13, 3);
    let s = bits(word, 12, 1);
    let r = bits(word, 21, 1);
    let mut scale = opc >> 1;
    let selem = ((opc & 1) << 1 | r) + 1;
    let (total, acc) = if scale == 3 {
        if l == 0 || s != 0 {
            return Err(Unsupported::new("ldnr"));
        }
        (
            selem << sz,
            format!("sl_ldr(c, {q}, {sz}, {selem}, {rt}, ea);"),
        )
    } else {
        let idx = if scale == 0 {
            (q << 3) | (s << 2) | sz
        } else if scale == 1 {
            if (sz & 1) != 0 {
                return Err(Unsupported::new("ld1 h size"));
            }
            (q << 2) | (s << 1) | (sz >> 1)
        } else if (sz & 2) != 0 {
            return Err(Unsupported::new("ld1 s size"));
        } else if (sz & 1) != 0 {
            if s != 0 {
                return Err(Unsupported::new("ld1 d S"));
            }
            scale = 3;
            q
        } else {
            (q << 1) | s
        };
        let name = if l != 0 { "lds" } else { "sts" };
        (
            selem << scale,
            format!("sl_{name}(c, {scale}, {selem}, {idx}, {rt}, ea);"),
        )
    };
    Ok((total, acc))
}

fn signed(base: &str, off: i64) -> String {
    if off >= 0 {
        format!("{base} + {off}")
    } else {
        format!("{base} - {}", -off)
    }
}

fn dst(rn: u32) -> String {
    if rn == 31 {
        "c->sp".to_string()
    } else {
        format!("c->x[{rn}]")
    }
}

fn block(lines: &[String]) -> String {
    format!("{{ {} }}", lines.join(" "))
}
