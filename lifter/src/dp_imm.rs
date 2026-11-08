//! Data-processing (immediate).

use crate::bits::{bits, decode_bit_masks, hx, ones, sext};
use crate::gpr::{r, set_reg, x};
use crate::{Insn, Unsupported};

pub(crate) fn dp_imm(word: u32, pc: u64) -> Result<Insn, Unsupported> {
    let op = bits(word, 23, 3);
    let sf = bits(word, 31, 1);
    let rd = bits(word, 0, 5);
    let rn = bits(word, 5, 5);
    if op <= 1 {
        let imm = sext((bits(word, 5, 19) << 2) | bits(word, 29, 2), 21);
        let val = if bits(word, 31, 1) != 0 {
            (pc & !0xfff).wrapping_add((imm << 12) as u64)
        } else {
            pc.wrapping_add(imm as u64)
        };
        return Ok(Insn::op(set_reg(1, rd, &hx(val & ones(64)), false)));
    }
    if op == 2 {
        let (opc, s, sh) = (bits(word, 30, 1), bits(word, 29, 1), bits(word, 22, 1));
        let imm = (bits(word, 10, 12) as u64) << (if sh == 0 { 0 } else { 12 });
        let a = r(sf, rn, true);
        if s != 0 {
            let fn_name = format!("{}{}", if opc == 0 { "adds" } else { "subs" }, width(sf));
            return Ok(Insn::op(set_reg(
                sf,
                rd,
                &format!("{fn_name}(c, {a}, {})", hx(imm)),
                false,
            )));
        }
        let expr = format!("{a} {} {}", if opc == 0 { "+" } else { "-" }, hx(imm));
        return Ok(Insn::op(set_reg(sf, rd, &expr, true)));
    }
    if op == 4 {
        let (opc, n) = (bits(word, 29, 2), bits(word, 22, 1));
        if sf == 0 && n != 0 {
            return Err(Unsupported::new("logical imm N=1 32-bit"));
        }
        let size = width(sf);
        let (imm, _) = decode_bit_masks(n, bits(word, 10, 6), bits(word, 16, 6), size, true)?;
        let a = r(sf, rn, false);
        let expr = match opc {
            0 => format!("{a} & {}", hx(imm)),
            1 => format!("{a} | {}", hx(imm)),
            2 => format!("{a} ^ {}", hx(imm)),
            _ => format!("logic{size}(c, {a} & {})", hx(imm)),
        };
        return Ok(Insn::op(set_reg(sf, rd, &expr, opc != 3)));
    }
    if op == 5 {
        return mov_wide(word, sf, rd);
    }
    if op == 6 {
        return bitfield(word, sf, rd, rn);
    }
    if op == 7 {
        let rm = bits(word, 16, 5);
        let lsb = bits(word, 10, 6);
        let size = width(sf);
        if lsb == 0 {
            return Ok(Insn::op(set_reg(sf, rd, &r(sf, rm, false), false)));
        }
        let expr = format!(
            "({} >> {lsb}) | ((uint{size}_t){} << {})",
            r(sf, rm, false),
            r(sf, rn, false),
            size - lsb
        );
        return Ok(Insn::op(set_reg(sf, rd, &expr, false)));
    }
    Err(Unsupported::new(format!("dp_imm {word:08x}")))
}

fn mov_wide(word: u32, sf: u32, rd: u32) -> Result<Insn, Unsupported> {
    let (opc, hw) = (bits(word, 29, 2), bits(word, 21, 2));
    if sf == 0 && hw > 1 {
        return Err(Unsupported::new("movw hw"));
    }
    let imm = (bits(word, 5, 16) as u64) << (hw * 16);
    let expr = match opc {
        0 => hx(!imm & ones(width(sf))),
        2 => hx(imm),
        3 => {
            let mask = !(0xffffu64 << (hw * 16)) & ones(64);
            format!("({} & {}) | {}", x(rd), hx(mask), hx(imm))
        }
        _ => return Err(Unsupported::new("movw opc")),
    };
    Ok(Insn::op(set_reg(sf, rd, &expr, false)))
}

fn bitfield(word: u32, sf: u32, rd: u32, rn: u32) -> Result<Insn, Unsupported> {
    let opc = bits(word, 29, 2);
    let n = bits(word, 22, 1);
    let immr = bits(word, 16, 6);
    let imms = bits(word, 10, 6);
    let size = width(sf);
    if n != sf {
        return Err(Unsupported::new("bitfield N"));
    }
    let (wmask, tmask) = decode_bit_masks(n, imms, immr, size, false)?;
    let src = r(sf, rn, false);
    let rot = if immr == 0 {
        src.clone()
    } else {
        format!("ROR{size}({src}, {immr})")
    };
    let expr = match opc {
        2 => format!("{rot} & {}", hx(wmask & tmask)),
        0 => {
            let top = format!("(uint{size}_t)(-(int{size}_t)(({src} >> {imms}) & 1))");
            format!(
                "({top} & {}) | ({rot} & {})",
                hx(!tmask & ones(size)),
                hx(wmask & tmask)
            )
        }
        1 => {
            let dst = r(sf, rd, false);
            let bot = format!(
                "(({dst} & {}) | ({rot} & {}))",
                hx(!wmask & ones(size)),
                hx(wmask)
            );
            format!(
                "({dst} & {}) | ({bot} & {})",
                hx(!tmask & ones(size)),
                hx(tmask)
            )
        }
        _ => return Err(Unsupported::new("bitfield opc")),
    };
    Ok(Insn::op(set_reg(sf, rd, &expr, false)))
}

fn width(sf: u32) -> u32 {
    if sf == 0 {
        32
    } else {
        64
    }
}
