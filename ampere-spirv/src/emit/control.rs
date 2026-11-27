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
                    self.module.kill();
                } else {
                    let cond = self.guard(guard);
                    let merge = self.module.id();
                    let killed = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(cond, killed, merge);
                    self.module.label_id(killed);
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
