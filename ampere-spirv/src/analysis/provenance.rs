//! Deliberately bounded provenance: only static CB64 origins within a basic
//! block. Unknown writes and control-flow joins erase facts, never guess them.
use super::*;
use crate::decode::{Alu, Dest};
use crate::instruction::Word;

type Origin = Option<(u8, u32)>;

pub(super) fn roots(words: &[Word], instructions: &[Inst]) -> (Vec<GlobalRoot>, u32) {
    let mut roots = Vec::new();
    let mut unresolved = 0;
    let mut registers: [Origin; 256] = [None; 256];
    let mut uniforms: [Origin; 64] = [None; 64];
    let leaders: std::collections::BTreeSet<_> = crate::blocks::plan(words, instructions)
        .steps
        .into_iter()
        .map(|step| step.index)
        .collect();
    for (index, instruction) in instructions.iter().copied().enumerate() {
        if leaders.contains(&index) {
            registers.fill(None);
            uniforms.fill(None);
        }
        let raw = words[index];
        let op = raw.opcode();
        let global = matches!(
            op,
            0x381 | 0x981 | 0x386 | 0x986 | 0x98e | 0x9a8 | 0x3a8 | 0x3a9 | 0xfae
        );
        if global {
            let memory = matches!(op, 0x381 | 0x981 | 0x386 | 0x986);
            let uniform_memory = matches!(op, 0x981 | 0x986);
            let descriptor = uniform_memory && raw.bits(76, 1) != 0;
            let extended = op == 0xfae || raw.bits(if uniform_memory { 90 } else { 72 }, 1) != 0;
            let uniform64 = uniform_memory && !descriptor && raw.bits(72, 1) != 0;
            let mut origins = Vec::new();
            if extended {
                if let Some(origin) = pair(&registers, raw.bits(24, 8) as usize) {
                    origins.push(origin);
                }
            }
            if uniform64 {
                let register = raw.bits(if op == 0x986 { 64 } else { 32 }, 6) as usize;
                if let Some(origin) = pair(&uniforms, register) {
                    origins.push(origin);
                }
            }
            // Uniform atomic addresses use UR[64], not the memory UR field.
            if !memory && op == 0x9a8 && extended {
                origins.clear();
                if let Some(origin) = pair(&uniforms, raw.bits(64, 6) as usize) {
                    origins.push(origin);
                }
            }
            let access = match op {
                0x381 | 0x981 | 0xfae => ACCESS_READ,
                0x386 | 0x986 => ACCESS_WRITE,
                _ => ACCESS_READ | ACCESS_WRITE,
            };
            let exact_address = if op == 0xfae {
                raw.bits(32, 12) == 0
            } else if memory {
                let ur = raw.bits(if op == 0x986 { 64 } else { 32 }, 6);
                let only_register = extended && (!uniform_memory || ur == 63);
                let only_uniform = uniform64 && raw.bits(24, 8) == 255;
                (raw.word(1) as i32 >> 8) == 0 && (only_register || only_uniform)
            } else {
                (raw.word(1) as i32 >> 8) == 0
            };
            // Candidate origins do not cover another dynamic address addend or
            // a displacement into a different allocation. Runtime also checks
            // that the complete access fits the admitted declared allocation.
            if origins.is_empty() || descriptor || !exact_address {
                unresolved |= access;
            }
            roots.extend(origins.into_iter().map(|(bank, byte)| GlobalRoot {
                instruction: index as u32 * 16,
                bank,
                byte,
                access,
                path: PointerPath::default(),
                extent: indexed::consumer::extent(
                    raw,
                    exact_address.then(|| GlobalDisplacement::constant(0)),
                ),
            }));
        }
        let mut unguarded = instruction;
        let guard = unguarded.take_guard();
        match instruction {
            Inst::ZeroRegs { dest, count, .. } => {
                for register in usize::from(dest)..(usize::from(dest) + usize::from(count)).min(255)
                {
                    registers[register] = None;
                }
            }
            Inst::Alu {
                dest, op, a, b, c, ..
            } => {
                // MOV is decoded as an integer add with two literal zeros.
                let value = if guard.is_always()
                    && matches!(op, Alu::IAdd)
                    && zero(b)
                    && zero(c)
                    && !a.abs
                    && !a.neg
                {
                    match a.val {
                        Val::Reg(r) => registers[r as usize],
                        Val::Ur(r) => uniforms.get(r as usize).copied().flatten(),
                        Val::CBuf { bank, byte } if bank < CBUF_COUNT as u32 => {
                            Some((bank as u8, byte))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                match dest {
                    Dest::Reg(r) if r != 255 => registers[r as usize] = value,
                    Dest::Ur(r) if r < 63 => uniforms[r as usize] = value,
                    _ => {}
                }
            }
            Inst::CBufLoad {
                dest,
                bank,
                byte,
                words,
                index: address,
                ..
            } => {
                for lane in 0..words {
                    let r = usize::from(dest) + usize::from(lane);
                    if r < 63 {
                        uniforms[r] =
                            (guard.is_always() && address.is_none() && bank < CBUF_COUNT as u32)
                                .then_some((bank as u8, byte + u32::from(lane) * 4));
                    }
                }
            }
            Inst::Ldc {
                dest,
                addr: 255,
                bank,
                offset,
                words,
                flat: false,
                ..
            } => {
                for lane in 0..words {
                    let r = usize::from(dest) + usize::from(lane);
                    if r < 255 {
                        registers[r] =
                            (guard.is_always() && offset >= 0 && bank < CBUF_COUNT as u32)
                                .then_some((bank as u8, offset as u32 + u32::from(lane) * 4));
                    }
                }
            }
            Inst::Nop | Inst::SetPred { .. } | Inst::AttrStore { .. } | Inst::Barrier => {}
            Inst::Native { .. } if matches!(op, 0xb82 | 0xab9 | 0xabb) => {
                let uniform = op != 0xb82;
                let kind = raw.bits(73, 3);
                let indexed = op != 0xab9;
                let static_index = !indexed || raw.bits(24, 8) == if uniform { 63 } else { 255 };
                let byte = raw.bits(38, 16);
                let bank = raw.bits(54, 5);
                let known = guard.is_always()
                    && static_index
                    && bank < CBUF_COUNT as u32
                    && kind >= 4
                    && (uniform || raw.bits(78, 2) == 0)
                    && (!indexed || byte < 0x8000);
                for lane in 0..if kind == 5 { 2 } else { 1 } {
                    let r = raw.bits(16, 8) as usize + lane;
                    let value = known.then_some((bank as u8, byte + lane as u32 * 4));
                    if uniform {
                        if r < 63 {
                            uniforms[r] = value;
                        }
                    } else if r < 255 {
                        registers[r] = value;
                    }
                }
            }
            Inst::Native { .. } if matches!(op, 0x923 | 0x232 | 0x832 | 0xa32) => {
                registers[raw.bits(16, 8) as usize] = None;
            }
            Inst::Native { .. }
                if matches!(
                    op,
                    0x386 | 0x986 | 0x927 | 0x992 | 0x9ab | 0xb1d | 0xb9b | 0x234 | 0x434 | 0x634
                ) => {}
            // Keeping stale register facts is worse than an explicit boundary.
            _ => {
                registers.fill(None);
                uniforms.fill(None);
            }
        }
    }
    (roots, unresolved)
}

fn pair(values: &[Origin], register: usize) -> Origin {
    let (bank, byte) = values.get(register).copied().flatten()?;
    let high = values.get(register + 1).copied().flatten()?;
    (high == (bank, byte.checked_add(4)?)).then_some((bank, byte))
}

fn zero(operand: Operand) -> bool {
    !operand.abs && !operand.neg && matches!(operand.val, Val::Imm(0) | Val::Reg(255) | Val::Ur(63))
}
