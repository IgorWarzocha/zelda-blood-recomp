//! Structured execution predication and block termination.
use super::*;

impl Gen {
    pub(super) fn branch_guard(&mut self, guard: BranchGuard) -> u32 {
        if guard.execution.is_always() {
            return self.guard(guard.condition);
        }
        let execution = self.guard(guard.execution);
        if guard.condition.is_always() {
            return execution;
        }
        let condition = self.guard(guard.condition);
        spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            execution,
            condition
        )
    }

    pub(super) fn term(&mut self, term: &Term, exit: u32, cont: u32) -> Result<(), Error> {
        match *term {
            Term::Exit {
                guard,
                condition,
                fall,
            } => {
                if guard.is_always() && condition.is_always() {
                    self.native_return();
                } else {
                    let outer = self.guard(guard);
                    let inner = self.guard(condition);
                    let condition =
                        spv_binary!(self.module, OpLogicalAnd, self.bool_ty, outer, inner);
                    let returned = self.module.id();
                    let merge = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(condition, returned, merge);
                    self.module.label_id(returned);
                    self.native_return();
                    self.module.label_id(merge);
                    self.goto(fall, cont, exit);
                }
            }
            Term::Fall(next) => self.goto(next, cont, exit),
            Term::Jump {
                target,
                fall,
                guard,
            } => {
                if guard.is_always() {
                    self.goto(target, cont, exit);
                } else {
                    let cond = self.branch_guard(guard);
                    let target = self.uconst(target as u32);
                    let fall = self.uconst(fall as u32);
                    let chosen = self.module.select(self.uint_ty, cond, target, fall);
                    self.store(self.pc, chosen);
                    self.module.branch(cont);
                }
            }
            Term::Indirect {
                reg,
                uniform,
                guard,
                fall,
            } => {
                let raw = if uniform {
                    self.operand(
                        Operand {
                            val: Val::Ur(reg),
                            abs: false,
                            neg: false,
                        },
                        false,
                    )?
                } else {
                    self.reg(reg)
                };
                let shift = self.uconst(4);
                let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, raw, shift);
                let condition = self.guard(guard);
                let fall = self.uconst(fall as u32);
                let index = self.module.select(self.uint_ty, condition, index, fall);
                self.store(self.pc, index);
                self.module.branch(cont);
            }
            Term::Kill { guard, fall } => {
                if guard.is_always() {
                    self.native_fault_flush();
                    self.module.kill();
                } else {
                    let cond = self.guard(guard);
                    let merge = self.module.id();
                    let killed = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(cond, killed, merge);
                    self.module.label_id(killed);
                    self.native_fault_flush();
                    self.module.kill();
                    self.module.label_id(merge);
                    self.goto(fall, cont, exit);
                }
            }
        }
        Ok(())
    }

    pub(super) fn goto(&mut self, next: usize, cont: u32, exit: u32) {
        if next == usize::MAX {
            self.module.branch(exit);
            return;
        }
        let next = self.uconst(next as u32);
        self.store(self.pc, next);
        self.module.branch(cont);
    }

    pub(super) fn inst(&mut self, stage: Stage, inst: &Inst) -> Result<(), Error> {
        if let Inst::Native { word, guard } = *inst {
            if word.opcode() == 0x3c2 {
                return self.native_instruction(word, guard);
            }
        }
        let mut instruction = *inst;
        let guard = instruction.take_guard();
        if guard.is_always()
            || self
                .guard_region
                .is_some_and(|active| predication::same_guard(active, guard))
        {
            return self.unconditional_inst(stage, &instruction);
        }
        // Divergent per-lane predication of a single pure ALU instruction costs
        // s_and_saveexec + s_cbranch_execz + s_or_b32 exec (~6+ cycles + branch).
        // Masking destination writes with OpSelect lowers to 1-cycle v_cndmask_b32.
        // Keep uniform guards (s_cbranch_scc0) and any memory/faultable/side-effecting
        // instruction behind a structured branch.
        if !guard.uniform
            && let Some(plan) = branchless_plan(inst)
        {
            return match plan {
                Branchless::Direct => self.unconditional_inst(stage, inst),
                Branchless::Masked { regs, preds } => {
                    let condition = self.guard(guard);
                    let old_regs = regs.map(|r| (r < 255).then(|| self.reg(r)));
                    let old_preds = preds.map(|p| {
                        (p < 7).then(|| self.module.load(self.bool_ty, self.preds[p as usize]))
                    });
                    self.unconditional_inst(stage, &instruction)?;
                    for (r, old) in regs.into_iter().zip(old_regs) {
                        if let Some(old) = old {
                            let new = self.reg(r);
                            let chosen = self.module.select(self.uint_ty, condition, new, old);
                            self.store(self.regs[r as usize], chosen);
                        }
                    }
                    for (p, old) in preds.into_iter().zip(old_preds) {
                        if let Some(old) = old {
                            let var = self.preds[p as usize];
                            let new = self.module.load(self.bool_ty, var);
                            let chosen = self.module.select(self.bool_ty, condition, new, old);
                            self.store(var, chosen);
                        }
                    }
                    Ok(())
                }
            };
        }
        let condition = self.guard(guard);
        let body = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(condition, body, merge);
        self.module.label_id(body);
        self.unconditional_inst(stage, &instruction)?;
        self.module.branch(merge);
        self.module.label_id(merge);
        Ok(())
    }
}

enum Branchless {
    /// `unconditional_inst` already masks all writes with `guard` via `OpSelect`.
    Direct,
    /// Save old register/predicate values before running `unconditional_inst`
    /// unconditionally, then `OpSelect` each destination under `guard`.
    Masked {
        regs: [u8; 2],  // 255 = unused
        preds: [u8; 2], // 7 = unused
    },
}

fn pure_operand(operand: Operand) -> bool {
    matches!(operand.val, Val::Reg(_) | Val::Ur(_) | Val::Imm(_))
}

fn dedup_pred(first: u8, second: u8) -> [u8; 2] {
    [first, if second == first { 7 } else { second }]
}

fn branchless_plan(inst: &Inst) -> Option<Branchless> {
    match *inst {
        Inst::Alu {
            dest: Dest::Reg(_),
            op,
            a,
            b,
            c,
            ..
        } if !matches!(op, Alu::Redux | Alu::FFmaRtz | Alu::FMulDirected { .. })
            && pure_operand(a)
            && pure_operand(b)
            && pure_operand(c) =>
        {
            Some(Branchless::Direct)
        }
        Inst::Sel {
            dest: Dest::Reg(_),
            a,
            b,
            ..
        } if pure_operand(a) && pure_operand(b) => Some(Branchless::Direct),
        Inst::ZeroRegs { dest, count, .. } if dest == 255 || count <= 4 => Some(Branchless::Direct),
        Inst::Plop { .. }
        | Inst::Prmt { uniform: false, .. }
        | Inst::Swz { .. }
        | Inst::R2p { .. }
        | Inst::P2r { uniform: false, .. } => Some(Branchless::Direct),
        Inst::SetPred {
            dest,
            second,
            uniform: false,
            a,
            b,
            ..
        } if pure_operand(a) && pure_operand(b) => Some(Branchless::Masked {
            regs: [255, 255],
            preds: dedup_pred(dest, second),
        }),
        Inst::Native { word, .. } => native_branchless_plan(word),
        _ => None,
    }
}

fn native_branchless_plan(word: crate::instruction::Word) -> Option<Branchless> {
    let op = word.opcode();
    match op {
        // IADD3 (non-uniform, non-CBUF)
        0x210 | 0x810 | 0xc10 => Some(Branchless::Masked {
            regs: [word.bits(16, 8) as u8, 255],
            preds: dedup_pred(word.bits(81, 3) as u8, word.bits(84, 3) as u8),
        }),
        // LOP3 / LEA (non-uniform, non-CBUF)
        0x212 | 0x812 | 0xc12 | 0x211 | 0x811 | 0xc11 => Some(Branchless::Masked {
            regs: [word.bits(16, 8) as u8, 255],
            preds: [word.bits(81, 3) as u8, 7],
        }),
        // IMAD / IMAD.WIDE / IMAD.HI (non-uniform, non-CBUF sources)
        0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x225 | 0x825 | 0x227 | 0x827
        | 0xa27 => {
            if !crate::decode::source(word, 1, false).is_ok_and(pure_operand)
                || !crate::decode::source(word, 2, false).is_ok_and(pure_operand)
            {
                return None;
            }
            let wide = matches!(op, 0x225 | 0x825);
            let high = matches!(op, 0x227 | 0x827 | 0xa27);
            let rd = word.bits(16, 8) as u8;
            if wide {
                if rd % 2 != 0 || rd >= 254 {
                    return None;
                }
                Some(Branchless::Masked {
                    regs: [rd, rd + 1],
                    preds: [word.bits(81, 3) as u8, 7],
                })
            } else if high {
                Some(Branchless::Masked {
                    regs: [rd, 255],
                    preds: [word.bits(81, 3) as u8, 7],
                })
            } else {
                Some(Branchless::Masked {
                    regs: [rd, 255],
                    preds: [word.bits(81, 3) as u8, 7],
                })
            }
        }
        // FMNMX (non-CBUF sources)
        0x209 | 0x809 | 0xc09 => {
            if !crate::decode::source(word, 0, true).is_ok_and(pure_operand)
                || !crate::decode::source(word, 1, true).is_ok_and(pure_operand)
            {
                return None;
            }
            Some(Branchless::Masked {
                regs: [word.bits(16, 8) as u8, 255],
                preds: [7, 7],
            })
        }
        // SHF (non-uniform, non-CBUF sources)
        0x219 | 0x419 | 0x819 | 0xc19 => {
            if !crate::decode::source(word, 1, false).is_ok_and(pure_operand)
                || !crate::decode::source(word, 2, false).is_ok_and(pure_operand)
            {
                return None;
            }
            Some(Branchless::Masked {
                regs: [word.bits(16, 8) as u8, 255],
                preds: [7, 7],
            })
        }
        // PLOP3 (non-uniform)
        0x81c => Some(Branchless::Masked {
            regs: [255, 255],
            preds: dedup_pred(word.bits(81, 3) as u8, word.bits(84, 3) as u8),
        }),
        // HADD2 (non-CBUF)
        0x230 | 0x430 => {
            let which = if op == 0x230 { 1 } else { 2 };
            (crate::decode::half_source(word, 0).is_ok_and(|s| pure_operand(s.value))
                && crate::decode::half_source(word, which).is_ok_and(|s| pure_operand(s.value)))
            .then_some(Branchless::Direct)
        }
        // HFMA2 (non-CBUF)
        0x231 | 0x431 | 0x831 => (crate::decode::half_source(word, 0)
            .is_ok_and(|s| pure_operand(s.value))
            && crate::decode::half_source(word, 1).is_ok_and(|s| pure_operand(s.value))
            && crate::decode::half_source(word, 2).is_ok_and(|s| pure_operand(s.value)))
        .then_some(Branchless::Direct),
        // HMUL2 / HMNMX2 (non-CBUF)
        0x232 | 0x832 | 0x240 | 0x840 => (crate::decode::half_source(word, 0)
            .is_ok_and(|s| pure_operand(s.value))
            && crate::decode::half_source(word, 1).is_ok_and(|s| pure_operand(s.value)))
        .then_some(Branchless::Direct),
        // HSETP2 (non-CBUF)
        0x234 | 0x434 => {
            let ok = crate::decode::half_source(word, 0).is_ok_and(|s| pure_operand(s.value))
                && (op == 0x434
                    || crate::decode::half_source(word, 1).is_ok_and(|s| pure_operand(s.value)));
            ok.then(|| Branchless::Masked {
                regs: [255, 255],
                preds: dedup_pred(word.bits(81, 3) as u8, word.bits(84, 3) as u8),
            })
        }
        _ => None,
    }
}

pub(super) fn branchless_pair_eligible(inst: &Inst) -> bool {
    !matches!(
        inst,
        Inst::Alu {
            op: Alu::Mufu { .. },
            ..
        }
    ) && branchless_plan(inst).is_some()
}
