//! Unpredicated vertex `R2UR` whose source is the same in every invocation
//! is a copy. Any other `R2UR` still broadcasts one elected lane.
//!
//! The proof covers only the entry block. An indirect branch, or any branch
//! back into that block, keeps every broadcast: the block would run again
//! after later divergent writes. A predicated `R2UR` also stays a broadcast,
//! including when no lane is enabled and the uniform register must be kept.

use crate::decode::{Alu, Dest, Guard, Inst, Operand, Val};
use crate::instruction::Word;
use crate::program::Stage;

pub(super) fn copies(stage: Stage, insts: &[Inst], words: &[Word]) -> Vec<u32> {
    if stage != Stage::Vertex || insts.len() != words.len() {
        return Vec::new();
    }
    let entry_end = insts
        .iter()
        .position(|inst| {
            matches!(
                inst,
                Inst::Branch { .. } | Inst::Exit { .. } | Inst::Kill { .. } | Inst::Indirect { .. }
            )
        })
        .unwrap_or(insts.len());
    let reenters = insts.iter().any(|inst| match inst {
        Inst::Indirect { .. } => true,
        Inst::Branch { target, .. } => *target < entry_end,
        _ => false,
    });
    if reenters {
        return Vec::new();
    }
    let mut state = Prefix::default();
    let mut found = Vec::new();
    for (index, inst) in insts.iter().copied().take(entry_end).enumerate() {
        if !state.step(&mut found, index as u32, inst) {
            break;
        }
    }
    found
}

struct Prefix {
    regs: [bool; 255],
    urs: [bool; 63],
    preds: [bool; 7],
    upreds: [bool; 7],
}

impl Default for Prefix {
    fn default() -> Self {
        Self {
            regs: [false; 255],
            urs: [false; 63],
            preds: [false; 7],
            upreds: [false; 7],
        }
    }
}

impl Prefix {
    fn step(&mut self, found: &mut Vec<u32>, index: u32, mut inst: Inst) -> bool {
        let guard = inst.take_guard();
        match inst {
            Inst::Nop | Inst::Barrier | Inst::AttrStore { .. } => true,
            Inst::ZeroRegs { dest, count, .. } => self.write_span(false, dest, count, true, guard),
            Inst::Alu {
                dest, op, a, b, c, ..
            } => {
                let uniform = self.alu(op, a, b, c);
                self.write_dest(dest, uniform, guard);
                true
            }
            Inst::SetPred {
                dest,
                second,
                uniform,
                a,
                b,
                input,
                ex,
                ..
            } => {
                let same = self.operand(a)
                    && self.operand(b)
                    && self.guard_uniform(input)
                    && ex.is_none_or(|g| self.guard_uniform(g));
                self.write_pred(uniform, dest, same, guard)
                    && self.write_pred(uniform, second, same, guard)
            }
            Inst::Sel {
                dest, cond, a, b, ..
            } => {
                let same = self.operand(a) && self.operand(b) && self.guard_uniform(cond);
                self.write_dest(dest, same, guard);
                true
            }
            Inst::AttrLoad { dest, count, .. } => self.write_span(false, dest, count, false, guard),
            Inst::Ipa { dest, .. } => self.write_span(false, dest, 1, false, guard),
            Inst::Special { dest, .. } => {
                self.write_dest(dest, false, guard);
                true
            }
            Inst::Ldc {
                dest, addr, words, ..
            } => self.write_span(false, dest, words, self.reg(addr), guard),
            Inst::CBufLoad {
                dest, words, index, ..
            } => {
                let same = index.is_none_or(|reg| self.reg(reg));
                self.write_span(true, dest, words, same, guard)
            }
            Inst::Native { word, .. } if word.opcode() == 0x3c2 => {
                self.r2ur(found, index, word, guard)
            }
            Inst::Native { word, .. } => self.native(word, guard),
            _ => false,
        }
    }

    fn alu(&self, op: Alu, a: Operand, b: Operand, c: Operand) -> bool {
        if matches!(op, Alu::Redux) {
            return true;
        }
        let predicates = match op {
            Alu::IMnmx { select, .. } => self.guard_uniform(select),
            Alu::FloatSet { input, .. } => self.guard_uniform(input),
            _ => true,
        };
        predicates && self.operand(a) && self.operand(b) && self.operand(c)
    }

    /// Unpredicated `R2UR` publishes one value to every lane. A uniform source
    /// makes that value each lane's own register.
    fn r2ur(&mut self, found: &mut Vec<u32>, index: u32, word: Word, guard: Guard) -> bool {
        let dest = word.bits(16, 8) as u8;
        let source = word.bits(24, 8) as u8;
        if guard.is_always() {
            if self.reg(source) && dest < 63 {
                found.push(index);
            }
            self.write_ur(dest, true, Guard::always());
        } else {
            self.write_ur(dest, false, Guard::always());
        }
        true
    }

    fn native(&mut self, word: Word, guard: Guard) -> bool {
        let op = word.opcode();
        if matches!(op, 0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890) {
            return self.iadd3(word, guard);
        }
        if matches!(op, 0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892) {
            return self.lop3(word, guard);
        }
        if matches!(
            op,
            0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x899 | 0x299 | 0x499
        ) {
            return self.shf(word, guard);
        }
        if matches!(op, 0xb82 | 0xab9 | 0xabb) {
            return self.constant(word, guard);
        }
        if matches!(op, 0x381 | 0x981) {
            return self.global_load(word, guard);
        }
        false
    }

    fn iadd3(&mut self, word: Word, guard: Guard) -> bool {
        let uniform = matches!(word.opcode(), 0x290 | 0x890);
        if word.bits(73, 1) != 0 || word.bits(76, 1) != 0 {
            return false;
        }
        let Some(mut same) = self.integer_sources(word) else {
            return false;
        };
        if word.bits(74, 1) != 0 {
            same &= self.pred_bit(word, 87, uniform) && self.pred_bit(word, 77, uniform);
        }
        let dest = if uniform {
            word.bits(16, 6) as u8
        } else {
            word.bits(16, 8) as u8
        };
        self.write_span(uniform, dest, 1, same, guard)
            && self.write_pred_bit(word, 81, uniform, same, guard)
            && self.write_pred_bit(word, 84, uniform, same, guard)
    }

    fn lop3(&mut self, word: Word, guard: Guard) -> bool {
        let uniform = matches!(word.opcode(), 0x292 | 0x892);
        if word.bits(80, 1) != 0 || word.bits(87, 4) != 15 {
            return false;
        }
        let Some(same) = self.integer_sources(word) else {
            return false;
        };
        let dest = if uniform {
            word.bits(16, 6) as u8
        } else {
            word.bits(16, 8) as u8
        };
        self.write_span(uniform, dest, 1, same, guard)
            && self.write_pred_bit(word, 81, uniform, same, guard)
    }

    fn shf(&mut self, word: Word, guard: Guard) -> bool {
        let op = word.opcode();
        let uniform = matches!(op, 0x899 | 0x299 | 0x499);
        if word.bits(77, 3) != 0 {
            return false;
        }
        let low = if uniform {
            self.ur(word.bits(24, 6) as u8)
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let high = if op == 0x499 {
            true
        } else if uniform {
            self.ur(word.bits(64, 6) as u8)
        } else {
            let Ok(source) = crate::decode::source(word, 2, false) else {
                return false;
            };
            self.operand(source)
        };
        let amount = if op == 0x899 {
            true
        } else if uniform {
            let bit = if op == 0x499 { 64 } else { 32 };
            self.ur(word.bits(bit, 6) as u8)
        } else {
            let Ok(source) = crate::decode::source(word, 1, false) else {
                return false;
            };
            self.operand(source)
        };
        let dest = if uniform {
            word.bits(16, 6) as u8
        } else {
            word.bits(16, 8) as u8
        };
        self.write_span(uniform, dest, 1, low && high && amount, guard)
    }

    fn constant(&mut self, word: Word, guard: Guard) -> bool {
        let op = word.opcode();
        let uniform = op != 0xb82;
        let indexed = op != 0xab9;
        let kind = word.bits(73, 3);
        let mode = if uniform { 0 } else { word.bits(78, 2) };
        if kind > 5 || !matches!(mode, 0 | 2) || (uniform && matches!(kind, 1 | 3)) {
            return false;
        }
        let base = if !indexed {
            true
        } else if uniform {
            self.ur(word.bits(24, 6) as u8)
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let components = if kind == 5 { 2u8 } else { 1 };
        self.write_span(uniform, word.bits(16, 8) as u8, components, base, guard)
    }

    fn global_load(&mut self, word: Word, guard: Guard) -> bool {
        let uniform = word.opcode() == 0x981;
        let kind = word.bits(73, 3);
        if kind > 6 {
            return false;
        }
        let descriptor = uniform && word.bits(76, 1) != 0;
        let register64 = word.bits(if uniform { 90 } else { 72 }, 1) != 0;
        let uniform64 = uniform && !descriptor && word.bits(72, 1) != 0;
        let reg = word.bits(24, 8) as u8;
        let ur = if uniform && !descriptor {
            word.bits(32, 6) as u8
        } else {
            63
        };
        let mut same = self.reg(reg) && self.ur(ur);
        if register64 {
            same &= self.reg(reg.saturating_add(1));
        }
        if uniform64 {
            same &= self.ur(ur.saturating_add(1));
        }
        let words = if kind < 4 { 1u8 } else { 1u8 << (kind - 4) };
        // A missing or unaligned address reports a fault and keeps the old
        // register. The same address faults together, so a uniform load
        // preserves uniformity and cannot create it.
        self.write_kept(false, word.bits(16, 8) as u8, words, same, guard)
    }

    fn integer_sources(&self, word: Word) -> Option<bool> {
        let op = word.opcode();
        let uniform = matches!(op, 0x290 | 0x890 | 0x292 | 0x892);
        if uniform && (word.bits(24, 8) > 63 || word.bits(64, 8) > 63) {
            return None;
        }
        if matches!(op, 0x290 | 0x292 | 0xc10 | 0xc12) && word.bits(32, 8) > 63 {
            return None;
        }
        let a = if uniform {
            self.ur(word.bits(24, 6) as u8)
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let c = if uniform {
            self.ur(word.bits(64, 6) as u8)
        } else {
            self.reg(word.bits(64, 8) as u8)
        };
        let b = match op {
            0x810 | 0x890 | 0x812 | 0x892 => true,
            0xa10 | 0xa12 => word.bits(91, 1) == 0,
            0xc10 | 0xc12 => self.ur(word.bits(32, 6) as u8),
            _ if uniform => self.ur(word.bits(32, 6) as u8),
            _ => self.reg(word.bits(32, 8) as u8),
        };
        Some(a && b && c)
    }

    fn pred_bit(&self, word: Word, bit: u32, uniform: bool) -> bool {
        let slot = word.bits(bit, 3) as u8;
        slot >= 7 || self.pred_uniform(uniform, slot)
    }

    fn write_pred_bit(
        &mut self,
        word: Word,
        bit: u32,
        uniform: bool,
        new_uniform: bool,
        guard: Guard,
    ) -> bool {
        let slot = word.bits(bit, 3) as u8;
        slot >= 7 || self.write_pred(uniform, slot, new_uniform, guard)
    }

    fn operand(&self, operand: Operand) -> bool {
        match operand.val {
            Val::Imm(_) | Val::CBuf { .. } => true,
            Val::Reg(reg) => self.reg(reg),
            Val::Ur(reg) => self.ur(reg),
        }
    }

    fn reg(&self, reg: u8) -> bool {
        reg == 255 || self.regs.get(usize::from(reg)).copied().unwrap_or(false)
    }

    fn ur(&self, reg: u8) -> bool {
        reg >= 63 || self.urs.get(usize::from(reg)).copied().unwrap_or(false)
    }

    fn guard_uniform(&self, guard: Guard) -> bool {
        guard.slot >= 7 || self.pred_uniform(guard.uniform, guard.slot)
    }

    fn pred_uniform(&self, uniform: bool, slot: u8) -> bool {
        if slot >= 7 {
            return true;
        }
        if uniform {
            self.upreds[usize::from(slot)]
        } else {
            self.preds[usize::from(slot)]
        }
    }

    fn merge(&self, old: bool, new_uniform: bool, guard: Guard) -> bool {
        if guard.is_always() {
            new_uniform
        } else if self.guard_uniform(guard) {
            old && new_uniform
        } else {
            false
        }
    }

    fn write_dest(&mut self, dest: Dest, new_uniform: bool, guard: Guard) {
        match dest {
            Dest::Reg(reg) => self.write_reg(reg, new_uniform, guard),
            Dest::Ur(reg) => self.write_ur(reg, new_uniform, guard),
        }
    }

    fn write_kept(
        &mut self,
        uniform_bank: bool,
        dest: u8,
        count: u8,
        new_uniform: bool,
        guard: Guard,
    ) -> bool {
        self.write_range(uniform_bank, dest, count, new_uniform, guard, true)
    }

    fn write_span(
        &mut self,
        uniform_bank: bool,
        dest: u8,
        count: u8,
        new_uniform: bool,
        guard: Guard,
    ) -> bool {
        self.write_range(uniform_bank, dest, count, new_uniform, guard, false)
    }

    fn write_range(
        &mut self,
        uniform_bank: bool,
        dest: u8,
        count: u8,
        new_uniform: bool,
        guard: Guard,
        kept: bool,
    ) -> bool {
        let limit: u16 = if uniform_bank { 63 } else { 255 };
        if count == 0 {
            return false;
        }
        if u16::from(dest) != limit && u16::from(dest) + u16::from(count) > limit {
            return false;
        }
        if u16::from(dest) == limit {
            return true;
        }
        for offset in 0..count {
            let reg = dest + offset;
            if !kept {
                if uniform_bank {
                    self.write_ur(reg, new_uniform, guard);
                } else {
                    self.write_reg(reg, new_uniform, guard);
                }
                continue;
            }
            let old = if uniform_bank {
                self.ur(reg)
            } else {
                self.reg(reg)
            };
            let value = self.guard_uniform(guard) && old && new_uniform;
            if uniform_bank {
                self.urs[usize::from(reg)] = value;
            } else {
                self.regs[usize::from(reg)] = value;
            }
        }
        true
    }

    fn write_reg(&mut self, reg: u8, new_uniform: bool, guard: Guard) {
        if reg >= 255 {
            return;
        }
        let old = self.regs[usize::from(reg)];
        self.regs[usize::from(reg)] = self.merge(old, new_uniform, guard);
    }

    fn write_ur(&mut self, reg: u8, new_uniform: bool, guard: Guard) {
        if reg >= 63 {
            return;
        }
        let old = self.urs[usize::from(reg)];
        self.urs[usize::from(reg)] = self.merge(old, new_uniform, guard);
    }

    fn write_pred(&mut self, uniform: bool, slot: u8, new_uniform: bool, guard: Guard) -> bool {
        if slot >= 7 {
            return true;
        }
        let old = self.pred_uniform(uniform, slot);
        let value = self.merge(old, new_uniform, guard);
        if uniform {
            self.upreds[usize::from(slot)] = value;
        } else {
            self.preds[usize::from(slot)] = value;
        }
        true
    }
}
