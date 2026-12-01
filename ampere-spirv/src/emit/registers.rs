//! Register operands, predicate banks and scalar SPIR-V values.
use super::*;

impl Gen {
    pub(super) fn operand(&mut self, operand: Operand, floating: bool) -> Result<u32, Error> {
        if floating {
            match operand.val {
                Val::Imm(mut bits) => {
                    if operand.abs {
                        bits &= 0x7fff_ffff;
                    }
                    if operand.neg {
                        bits ^= 0x8000_0000;
                    }
                    return Ok(self.uconst(bits));
                }
                Val::Reg(255) => {
                    return Ok(if operand.neg {
                        self.uconst(0x8000_0000)
                    } else {
                        self.zero
                    });
                }
                Val::Ur(reg) if reg >= 63 => {
                    return Ok(if operand.neg {
                        self.uconst(0x8000_0000)
                    } else {
                        self.zero
                    });
                }
                _ => {}
            }
        } else if operand.neg {
            match operand.val {
                Val::Imm(bits) => return Ok(self.uconst(0u32.wrapping_sub(bits))),
                Val::Reg(255) => return Ok(self.zero),
                Val::Ur(reg) if reg >= 63 => return Ok(self.zero),
                _ => {}
            }
        }
        let mut raw = match operand.val {
            Val::Reg(reg) => self.reg(reg),
            Val::Ur(reg) => {
                if reg >= 63 {
                    self.zero
                } else {
                    self.load(self.fn_uint, self.urs[reg as usize])
                }
            }
            Val::Imm(bits) => self.uconst(bits),
            Val::CBuf { bank, byte } => self.cbuf_word(bank, byte / 4)?,
        };
        if floating {
            if operand.abs || operand.neg {
                let mut value = self.bitcast(self.float_ty, raw);
                if operand.abs {
                    value = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
                }
                if operand.neg {
                    value = self.module.fneg(self.float_ty, value);
                }
                raw = self.bitcast(self.uint_ty, value);
            }
        } else if operand.neg {
            raw = spv_binary!(self.module, OpISub, self.uint_ty, self.zero, raw);
        }
        Ok(raw)
    }

    /// Resolve a guest operand directly into an F32 SPIR-V value without a
    /// `uint -> float -> uint -> float` bitcast round-trip.
    pub(super) fn foperand(&mut self, operand: Operand) -> Result<u32, Error> {
        let raw = match operand.val {
            Val::Imm(mut bits) => {
                if operand.abs {
                    bits &= 0x7fff_ffff;
                }
                if operand.neg {
                    bits ^= 0x8000_0000;
                }
                return Ok(self.fconst(bits));
            }
            Val::Reg(255) => {
                return Ok(self.fconst(if operand.neg { 0x8000_0000 } else { 0 }));
            }
            Val::Ur(reg) if reg >= 63 => {
                return Ok(self.fconst(if operand.neg { 0x8000_0000 } else { 0 }));
            }
            Val::Reg(reg) => self.reg(reg),
            Val::Ur(reg) => self.load(self.fn_uint, self.urs[reg as usize]),
            Val::CBuf { bank, byte } => self.cbuf_word(bank, byte / 4)?,
        };
        let mut value = self.bitcast(self.float_ty, raw);
        if operand.abs {
            value = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
        }
        if operand.neg {
            value = self.module.fneg(self.float_ty, value);
        }
        Ok(value)
    }

    pub(super) fn write(&mut self, dest: Dest, value: u32, guard: Guard) {
        let var = match dest {
            Dest::Reg(255) | Dest::Ur(63) => return,
            Dest::Reg(reg) => self.regs[reg as usize],
            Dest::Ur(reg) => {
                if reg >= 64 {
                    return;
                }
                self.urs[reg as usize]
            }
        };
        let value = if guard.is_always() {
            value
        } else {
            let old = self.load(self.fn_uint, var);
            let cond = self.guard(guard);
            self.module.select(self.uint_ty, cond, value, old)
        };
        self.store(var, value);
    }

    pub(super) fn bitcast(&mut self, ty: u32, value: u32) -> u32 {
        spv_unary!(self.module, OpBitcast, ty, value)
    }

    pub(super) fn reg(&mut self, index: u8) -> u32 {
        if index == 255 {
            self.zero
        } else {
            self.load(self.fn_uint, self.regs[index as usize])
        }
    }

    pub(super) fn load(&mut self, _pointer_ty: u32, var: u32) -> u32 {
        self.module.load(self.uint_ty, var)
    }

    pub(super) fn store(&mut self, var: u32, value: u32) {
        self.module.store(var, value);
    }

    pub(super) fn uconst(&mut self, bits: u32) -> u32 {
        self.module.constant(self.uint_ty, bits)
    }

    pub(super) fn uint_literal(&self, id: u32) -> Option<u32> {
        self.module.word_literal(self.uint_ty, id)
    }

    pub(super) fn uint_offset(&mut self, base: u32, byte: u32) -> u32 {
        // The vertex C0/BaseInstance bridge still distinguishes an original
        // literal operand from an indexed or scalar fallback expression.
        if self.stage == Stage::Vertex {
            let byte = self.uconst(byte);
            return spv_binary!(self.module, OpIAdd, self.uint_ty, base, byte);
        }
        if let Some(base) = self.uint_literal(base) {
            return self.uconst(base.wrapping_add(byte));
        }
        if byte == 0 {
            return base;
        }
        let byte = self.uconst(byte);
        spv_binary!(self.module, OpIAdd, self.uint_ty, base, byte)
    }

    pub(super) fn fconst(&mut self, bits: u32) -> u32 {
        self.module.constant(self.float_ty, bits)
    }

    pub(super) fn guard(&mut self, guard: Guard) -> u32 {
        if guard.slot == 7 {
            return if guard.negate {
                self.false_id
            } else {
                self.true_id
            };
        }
        let pointer = if guard.uniform {
            self.upreds[guard.slot as usize]
        } else {
            self.preds[guard.slot as usize]
        };
        let value = self.module.load(self.bool_ty, pointer);
        if guard.negate {
            spv_unary!(self.module, OpLogicalNot, self.bool_ty, value)
        } else {
            value
        }
    }
}
