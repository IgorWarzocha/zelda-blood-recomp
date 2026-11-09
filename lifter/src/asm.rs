//! Inline-asm lowering of FP and AdvSIMD words.

use std::collections::BTreeSet;
use std::mem::offset_of;

use crate::Unsupported;
use crate::bits::{bits, hx, sext};
use crate::insn::{AsmInsn, GuestGpr, Insn};

const SCRATCH: [u8; 9] = [9, 10, 11, 12, 13, 14, 15, 16, 17];

pub(crate) fn ldst(word: u32, pc: u64) -> Result<Insn, Unsupported> {
    let rt = bits(word, 0, 5) as u8;
    if bits(word, 27, 3) == 0b011 && bits(word, 24, 2) == 0 {
        let opc = bits(word, 30, 2);
        let (size, o) = match opc {
            0 => (2u32, 1u32),
            1 => (3, 1),
            2 => (0, 3),
            _ => return Err(Unsupported::new("ldr literal opc")),
        };
        let addr = pc.wrapping_add((sext(bits(word, 5, 19), 19) * 4) as u64);
        let new = (size << 30) | 0x3d00_0000 | (o << 22) | (31 << 5) | rt as u32;
        let mut vregs = BTreeSet::new();
        vregs.insert(rt);
        return Ok(Insn::Asm(AsmInsn::new(
            new,
            vregs,
            Vec::new(),
            false,
            vec![(5, addr)],
        )));
    }
    if bits(word, 31, 1) == 0 && matches!(bits(word, 24, 6), 0b001100 | 0b001101) {
        return structure(word, rt);
    }
    let rn = bits(word, 5, 5);
    let mut gprs = vec![(5, gpr(rn))];
    let mut vregs = BTreeSet::from([rt]);
    if bits(word, 27, 3) == 0b101 {
        vregs.insert(bits(word, 10, 5) as u8);
    } else if bits(word, 27, 3) == 0b111
        && bits(word, 24, 2) == 0
        && bits(word, 21, 1) != 0
        && bits(word, 10, 2) == 2
    {
        let rm = bits(word, 16, 5);
        if rm != 31 {
            gprs.push((16, GuestGpr::X(rm as u8)));
        }
    }
    Ok(Insn::Asm(AsmInsn::new(
        word,
        vregs,
        gprs,
        false,
        Vec::new(),
    )))
}

fn structure(word: u32, rt: u8) -> Result<Insn, Unsupported> {
    let post = bits(word, 23, 1);
    let rn = bits(word, 5, 5);
    let rm = bits(word, 16, 5);
    let n = if bits(word, 24, 1) == 0 {
        match bits(word, 12, 4) {
            0 | 2 => 4,
            4 | 6 => 3,
            7 => 1,
            8 | 10 => 2,
            _ => return Err(Unsupported::new("ldst multiple opcode")),
        }
    } else {
        ((bits(word, 13, 1) << 1) | bits(word, 21, 1)) + 1
    };
    let vregs = (0..n).map(|i| (rt + i as u8) % 32).collect();
    let mut gprs = vec![(5, gpr(rn))];
    if post != 0 && rm != 31 {
        gprs.push((16, GuestGpr::X(rm as u8)));
    }
    Ok(Insn::Asm(AsmInsn::new(
        word,
        vregs,
        gprs,
        false,
        Vec::new(),
    )))
}

pub(crate) fn fp_simd(word: u32) -> Insn {
    let rd = bits(word, 0, 5);
    let rn = bits(word, 5, 5);
    let rm = bits(word, 16, 5);
    let ra = bits(word, 10, 5);
    let mut vregs = BTreeSet::from([rd as u8, rn as u8, rm as u8, ra as u8]);
    let mut gprs = Vec::new();
    if (word & 0x5f20_fc00) == 0x1e20_0000 {
        let opcode = bits(word, 16, 3);
        if matches!(opcode, 0 | 1 | 4 | 5 | 6) {
            gprs = vec![(0, rd)];
            vregs = BTreeSet::from([rn as u8]);
        } else {
            gprs = vec![(5, rn)];
            vregs = BTreeSet::from([rd as u8]);
        }
    } else if (word & 0x5f20_0000) == 0x1e00_0000 {
        let opcode = bits(word, 16, 3);
        if opcode <= 1 {
            gprs = vec![(0, rd)];
            vregs = BTreeSet::from([rn as u8]);
        } else {
            gprs = vec![(5, rn)];
            vregs = BTreeSet::from([rd as u8]);
        }
    } else if (word & 0x9fe0_8400) == 0x0e00_0400 && bits(word, 29, 1) == 0 {
        let imm4 = bits(word, 11, 4);
        if matches!(imm4, 1 | 3) {
            gprs = vec![(5, rn)];
            vregs = BTreeSet::from([rd as u8]);
        } else if matches!(imm4, 5 | 7) {
            gprs = vec![(0, rd)];
            vregs = BTreeSet::from([rn as u8]);
        } else {
            vregs = BTreeSet::from([rd as u8, rn as u8]);
        }
    } else if (word & 0xbfe0_8c00) == 0x0e00_0000 {
        let n = bits(word, 13, 2) + 1;
        vregs = BTreeSet::from([rd as u8, rm as u8]);
        for i in 0..n {
            vregs.insert((rn as u8).wrapping_add(i as u8) % 32);
        }
    }
    let mut flags = false;
    if (word & 0x5f20_3c00) == 0x1e20_2000
        || matches!(word & 0x5f20_0c00, 0x1e20_0400 | 0x1e20_0c00)
    {
        flags = true;
    }
    let gprs = gprs
        .into_iter()
        .filter(|(_, reg)| *reg != 31)
        .map(|(pos, reg)| (pos as u8, GuestGpr::X(reg as u8)))
        .collect();
    Insn::Asm(AsmInsn::new(word, vregs, gprs, flags, Vec::new()))
}

fn gpr(reg: u32) -> GuestGpr {
    if reg == 31 {
        GuestGpr::Sp
    } else {
        GuestGpr::X(reg as u8)
    }
}

/// One asm block for a run of [`AsmInsn`]s. Scratch is x9-x17.
pub fn emit_asm_batch(batch: &[AsmInsn]) -> Result<String, Unsupported> {
    let mut vregs = BTreeSet::new();
    let mut gmap: Vec<(GuestGpr, u8)> = Vec::new();
    let mut flags = false;
    let mut consts: Vec<(u8, u64)> = Vec::new();
    let mut words = Vec::new();
    for insn in batch {
        vregs.extend(insn.vregs.iter().copied());
        flags |= insn.flags;
        let mut word = insn.word;
        for &(pos, reg) in &insn.gprs {
            let scratch = match gmap.iter().find(|(have, _)| *have == reg) {
                Some((_, scratch)) => *scratch,
                None => {
                    let scratch = scratch_at(gmap.len() + consts.len())?;
                    gmap.push((reg, scratch));
                    scratch
                }
            };
            word = (word & !(31 << pos)) | (u32::from(scratch) << pos);
        }
        for &(pos, val) in &insn.consts {
            let scratch = scratch_at(gmap.len() + consts.len())?;
            consts.push((scratch, val));
            word = (word & !(31 << pos)) | (u32::from(scratch) << pos);
        }
        words.push(word);
    }

    let mut lines = Vec::new();
    let mut inputs = vec!["\"r\"(c)".to_string()];
    for (reg, scratch) in &gmap {
        lines.push(format!("ldr x{scratch}, [%0, #{}]", gpr_offset(*reg)?));
    }
    for (scratch, val) in &consts {
        inputs.push(format!("\"r\"({})", hx(*val)));
        lines.push(format!("mov x{scratch}, %{}", inputs.len() - 1));
    }
    for reg in &vregs {
        lines.push(format!("ldr q{reg}, [%0, #{}]", vector_offset(*reg)));
    }
    if flags {
        lines.push(format!("ldr x16, [%0, #{}]", offset_of!(cpu::Cpu, nzcv)));
        lines.push("msr nzcv, x16".to_string());
    }
    for word in &words {
        lines.push(format!(".inst 0x{word:08x}"));
    }
    if flags {
        lines.push("mrs x16, nzcv".to_string());
        lines.push(format!("str x16, [%0, #{}]", offset_of!(cpu::Cpu, nzcv)));
    }
    for reg in &vregs {
        lines.push(format!("str q{reg}, [%0, #{}]", vector_offset(*reg)));
    }
    for (reg, scratch) in &gmap {
        lines.push(format!("str x{scratch}, [%0, #{}]", gpr_offset(*reg)?));
    }

    let mut clobber = Vec::new();
    for reg in &vregs {
        clobber.push(format!("\"v{reg}\""));
    }
    let mut scratches: BTreeSet<u8> = gmap.iter().map(|(_, scratch)| *scratch).collect();
    scratches.extend(consts.iter().map(|(scratch, _)| *scratch));
    if flags {
        scratches.insert(16);
    }
    for scratch in &scratches {
        clobber.push(format!("\"x{scratch}\""));
    }
    clobber.push("\"cc\"".to_string());
    clobber.push("\"memory\"".to_string());
    let body = lines.join("\\n\\t");
    Ok(format!(
        "__asm__ volatile(\"{body}\" :: {} : {});",
        inputs.join(", "),
        clobber.join(", ")
    ))
}

fn scratch_at(index: usize) -> Result<u8, Unsupported> {
    SCRATCH
        .get(index)
        .copied()
        .ok_or_else(|| Unsupported::new("scratch exhausted"))
}

fn gpr_offset(reg: GuestGpr) -> Result<usize, Unsupported> {
    match reg {
        GuestGpr::Sp => Ok(offset_of!(cpu::Cpu, sp)),
        GuestGpr::X(index) if index < 31 => Ok(offset_of!(cpu::Cpu, x) + 8 * index as usize),
        GuestGpr::X(_) => Err(Unsupported::new("asm gpr")),
    }
}

fn vector_offset(reg: u8) -> usize {
    offset_of!(cpu::Cpu, v) + 16 * reg as usize
}
