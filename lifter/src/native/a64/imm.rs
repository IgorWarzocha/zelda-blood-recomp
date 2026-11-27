// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
use super::bits::{decode_bit_masks, sext};
use super::common::*;
use super::ir::*;
use super::ops::Op;
use yaxpeax_arch::{Decoder, U8Reader};
use yaxpeax_arm::armv8::a64::{InstDecoder, Opcode, Operand, SizeCode};

fn addsub_immediate(w: u32) -> Option<Vec<Stmt>> {
    let insn = InstDecoder::default()
        .decode(&mut U8Reader::new(&w.to_le_bytes()))
        .ok()?;
    let [dest, Operand::RegisterOrSP(size, rn), imm, Operand::Nothing] = insn.operands else {
        return None;
    };
    let (rd, sub, set_flags) = match (insn.opcode, dest) {
        (Opcode::ADD, Operand::RegisterOrSP(_, rd)) => (rd, false, false),
        (Opcode::SUB, Operand::RegisterOrSP(_, rd)) => (rd, true, false),
        (Opcode::ADDS, Operand::Register(_, rd)) => (rd, false, true),
        (Opcode::SUBS, Operand::Register(_, rd)) => (rd, true, true),
        _ => return None,
    };
    let imm = match imm {
        Operand::Immediate(value) => u64::from(value),
        Operand::ImmShift(value, 12) => u64::from(value) << 12,
        _ => return None,
    };
    Some(addsub(
        size == SizeCode::X,
        sub,
        set_flags,
        rsp(rn.into()),
        c(imm),
        rd.into(),
        true,
    ))
}

pub(super) fn dp_imm(pc: u64, w: u32) -> Option<Vec<Stmt>> {
    let rd = field(w, 0, 5);
    let rn = field(w, 5, 5);
    let sf = w >> 31 == 1;
    let mut out = Vec::new();

    if field(w, 24, 5) == 0b10000 {
        let imm = sext(((field(w, 5, 19) << 2) | field(w, 29, 2)) as u64, 21);
        let value = if w >> 31 == 0 {
            pc.wrapping_add(imm)
        } else {
            (pc & !0xfff).wrapping_add(imm << 12)
        };
        wz(&mut out, rd, c(value));
        return Some(out);
    }

    match field(w, 23, 6) {
        0b100010 => addsub_immediate(w),
        0b100100 => {
            let n = field(w, 22, 1);
            if !sf && n == 1 {
                return None;
            }
            let (imm, _) = decode_bit_masks(
                n,
                field(w, 10, 6),
                field(w, 16, 6),
                true,
                if sf { 64 } else { 32 },
            )?;
            let opc = field(w, 29, 2);
            let o = [Op::And, Op::Or, Op::Xor, Op::And][opc as usize];
            out.push(Stmt::Let(0, width(op2(o, rz(rn), c(imm)), sf)));
            if opc == 3 {
                out.push(Stmt::SetNzcv(logic_flags(sf, t(0))));
                wz(&mut out, rd, t(0));
            } else {
                wsp(&mut out, rd, t(0));
            }
            Some(out)
        }
        0b100101 => {
            let opc = field(w, 29, 2);
            let hw = field(w, 21, 2);
            if opc == 1 || (!sf && hw >= 2) {
                return None;
            }
            let shift = hw * 16;
            let imm = (field(w, 5, 16) as u64) << shift;
            let mask = if sf { u64::MAX } else { 0xffff_ffff };
            let value = match opc {
                0 => c(!imm & mask),
                2 => c(imm),
                _ => width(
                    op2(
                        Op::Or,
                        op2(Op::And, rz(rd), c(!(0xffffu64 << shift))),
                        c(imm),
                    ),
                    sf,
                ),
            };
            wz(&mut out, rd, value);
            Some(out)
        }
        0b100110 => {
            let opc = field(w, 29, 2);
            let n = field(w, 22, 1);
            let immr = field(w, 16, 6);
            let imms = field(w, 10, 6);
            if opc == 3 || (sf as u32) != n || (!sf && (immr >= 32 || imms >= 32)) {
                return None;
            }
            let (wmask, tmask) = decode_bit_masks(n, imms, immr, false, if sf { 64 } else { 32 })?;
            let (r, s) = (c(immr as u64), c(imms as u64));
            let value = match (opc, sf) {
                (0, true) => op(Op::Sbfm64, vec![rz(rn), r, s, c(wmask), c(tmask)]),
                (0, false) => op(Op::Sbfm32, vec![rz(rn), r, s, c(wmask), c(tmask)]),
                (1, true) => op(Op::Bfm64, vec![rz(rd), rz(rn), r, c(wmask), c(tmask)]),
                (1, false) => op(Op::Bfm32, vec![rz(rd), rz(rn), r, c(wmask), c(tmask)]),
                (_, true) => op(Op::Ubfm64, vec![rz(rn), r, c(wmask), c(tmask)]),
                (_, false) => op(Op::Ubfm32, vec![rz(rn), r, c(wmask), c(tmask)]),
            };
            wz(&mut out, rd, value);
            Some(out)
        }
        0b100111 => {
            let n = field(w, 22, 1);
            let lsb = field(w, 10, 6);
            if field(w, 29, 2) != 0
                || field(w, 21, 1) != 0
                || (sf as u32) != n
                || (!sf && lsb >= 32)
            {
                return None;
            }
            let rm = field(w, 16, 5);
            let o = if sf { Op::Extr64 } else { Op::Extr32 };
            wz(&mut out, rd, op3(o, rz(rn), rz(rm), c(lsb as u64)));
            Some(out)
        }
        _ => None,
    }
}
