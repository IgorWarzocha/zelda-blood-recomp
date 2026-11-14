//! Architectural GPR dependencies for instructions inside a matrix region.
use super::*;

#[derive(Default)]
pub(super) struct Effects {
    pub reads: BTreeSet<u8>,
    pub writes: BTreeSet<u8>,
    pub unconditional: bool,
    pub faults: bool,
}

impl Effects {
    fn read(&mut self, source: Operand) {
        match source.val {
            Val::Reg(reg) if reg != 255 => {
                self.reads.insert(reg);
            }
            Val::CBuf { .. } => self.faults = true,
            _ => {}
        }
    }

    fn destination(&mut self, dest: Dest) {
        if let Dest::Reg(reg) = dest
            && reg != 255
        {
            self.writes.insert(reg);
        }
    }

    fn registers(set: &mut BTreeSet<u8>, first: u32, count: u32) -> Option<()> {
        if first != 255 {
            if first.checked_add(count)? > 255 {
                return None;
            }
            set.extend((first..first + count).map(|reg| reg as u8));
        }
        Some(())
    }
}

pub(super) fn instruction(inst: &Inst) -> Option<Effects> {
    let mut inst = *inst;
    let mut effect = Effects {
        unconditional: inst.take_guard().is_always(),
        ..Effects::default()
    };
    match inst {
        Inst::Nop | Inst::Plop { .. } => {}
        Inst::ZeroRegs { dest, count, .. } => {
            Effects::registers(&mut effect.writes, u32::from(dest), u32::from(count))?;
        }
        Inst::Alu { dest, a, b, c, .. } => {
            for source in [a, b, c] {
                effect.read(source);
            }
            effect.destination(dest);
        }
        Inst::SetPred { a, b, .. } => {
            effect.read(a);
            effect.read(b);
        }
        Inst::Sel { dest, a, b, .. } => {
            effect.read(a);
            effect.read(b);
            effect.destination(dest);
        }
        Inst::Special { dest, .. } => effect.destination(dest),
        Inst::Native { word, .. } => native(word, &mut effect)?,
        // Control, collectives and unmodelled accesses end the region. Their
        // original emitter receives fully materialised architectural registers.
        _ => return None,
    }
    // A faulting load can leave its destination unchanged. Materialise an old
    // fragment before any such overwrite, even when the instruction is not
    // predicated, so the fault arm preserves the architectural old value.
    effect.unconditional &= !effect.faults;
    Some(effect)
}

fn native(word: Word, effect: &mut Effects) -> Option<()> {
    let op = word.opcode();
    let dest = word.bits(16, 8);
    match op {
        // These instructions operate exclusively on UR and predicate banks.
        0x290 | 0x890 | 0x292 | 0x892 | 0x291 | 0x891 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4
        | 0x8a4 | 0x2a5 | 0x8a5 | 0x81c | 0x89c => {}
        0x210 | 0x810 | 0xa10 | 0xc10 | 0x212 | 0x812 | 0xa12 | 0xc12 => {
            for bit in [24, 64] {
                Effects::registers(&mut effect.reads, word.bits(bit, 8), 1)?;
            }
            match op {
                0x210 | 0x212 => Effects::registers(&mut effect.reads, word.bits(32, 8), 1)?,
                0xa10 | 0xa12 => effect.faults = true,
                _ => {}
            }
            Effects::registers(&mut effect.writes, dest, 1)?;
        }
        0x231 | 0x431 | 0x631 | 0x831 | 0xa31 => {
            for input in 0..3 {
                effect.read(crate::decode::half_source(word, input).ok()?.value);
            }
            Effects::registers(&mut effect.writes, dest, 1)?;
        }
        0x211 | 0x811 | 0xa11 | 0xc11 => {
            Effects::registers(&mut effect.reads, word.bits(24, 8), 1)?;
            match op {
                0x211 => Effects::registers(&mut effect.reads, word.bits(32, 8), 1)?,
                0xa11 => effect.faults = true,
                _ => {}
            }
            if word.bits(80, 1) != 0 && word.bits(73, 1) == 0 {
                Effects::registers(&mut effect.reads, word.bits(64, 8), 1)?;
            }
            Effects::registers(&mut effect.writes, dest, 1)?;
        }
        0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x225 | 0x625 | 0x825 | 0x227
        | 0x827 | 0xa27 => {
            let wide = matches!(op, 0x225 | 0x625 | 0x825);
            let pair = wide || matches!(op, 0x227 | 0x827 | 0xa27);
            Effects::registers(&mut effect.reads, word.bits(24, 8), 1)?;
            if op == 0x625 {
                Effects::registers(&mut effect.reads, word.bits(64, 8), 1)?;
                effect.faults = true;
            } else {
                for input in [1, 2] {
                    effect.read(crate::decode::source(word, input, false).ok()?);
                }
                if pair && word.bits(64, 8) != 255 {
                    Effects::registers(&mut effect.reads, (word.bits(64, 8) + 1).min(255), 1)?;
                }
            }
            Effects::registers(&mut effect.writes, dest, if wide { 2 } else { 1 })?;
        }
        0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 => {
            Effects::registers(&mut effect.reads, word.bits(24, 8), 1)?;
            for input in [1, 2] {
                effect.read(crate::decode::source(word, input, false).ok()?);
            }
            Effects::registers(&mut effect.writes, dest, 1)?;
        }
        0x83b => {
            let mode = word.bits(72, 2);
            if mode == 3 {
                return None;
            }
            Effects::registers(&mut effect.reads, word.bits(24, 8), 1)?;
            Effects::registers(&mut effect.writes, dest, 1 << mode)?;
            effect.faults = true;
        }
        0x983 | 0x984 | 0x387 | 0x388 | 0x987 | 0x988 => {
            let kind = word.bits(73, 3);
            if kind > 6 {
                return None;
            }
            let count = if kind < 4 { 1 } else { 1 << (kind - 4) };
            Effects::registers(&mut effect.reads, word.bits(24, 8), 1)?;
            if matches!(op, 0x983 | 0x984) {
                Effects::registers(&mut effect.writes, dest, count)?;
            } else {
                Effects::registers(&mut effect.reads, word.bits(32, 8), count)?;
            }
            effect.faults = true;
        }
        _ => return None,
    }
    Some(())
}
