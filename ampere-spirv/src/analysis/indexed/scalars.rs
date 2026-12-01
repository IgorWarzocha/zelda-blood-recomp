//! Scalar value facts, separate from correlated CB64 pointer origins and carries.
use crate::interface::{Rebinding, ScalarBuiltin, ScalarExpr, ScalarOp};
use crate::{
    decode::{Alu, ConversionRound, Dest, Inst, Operand, Val},
    instruction::Word,
};
mod handles;
mod native;
mod predicates;
mod ranges;
mod reached;

type Value = Option<ScalarExpr>;

// Scalar writes preserve exact value names, not merely equal expression trees.
type Bank<const PAGES: usize> = super::banks::Bank<Value, PAGES>;

impl<const PAGES: usize> Bank<PAGES> {
    fn set(&mut self, index: usize, value: Value) {
        let identical = match (&self[index], &value) {
            (None, None) => true,
            (Some(old), Some(new)) => old.runtime_identity() == new.runtime_identity(),
            _ => false,
        };
        if !identical {
            self[index] = value;
        }
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    registers: Bank<16>,
    uniforms: Bank<4>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    registers: Bank<16>,
    uniforms: Bank<4>,
    sampled: Sampled,
    predicates: [[Value; 7]; 2],
    reached: Vec<ScalarExpr>,
    image_sources: Option<handles::Sources>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            registers: Bank::default(),
            uniforms: Bank::default(),
            sampled: Sampled::default(),
            predicates: std::array::from_fn(|_| std::array::from_fn(|_| None)),
            reached: Vec::new(),
            image_sources: None,
        }
    }
}

fn binary(op: ScalarOp, a: Value, b: Value) -> Value {
    if matches!(op, ScalarOp::Mul | ScalarOp::And)
        && (a.as_ref().and_then(ScalarExpr::as_constant) == Some(0)
            || b.as_ref().and_then(ScalarExpr::as_constant) == Some(0))
    {
        return Some(ScalarExpr::constant(0));
    }
    ScalarExpr::binary(op, a?, b?)
}

fn negate(value: Value) -> Value {
    binary(ScalarOp::Sub, Some(ScalarExpr::constant(0)), value)
}

impl State {
    pub(super) fn register(&self, register: usize) -> Value {
        if register == 255 {
            Some(ScalarExpr::constant(0))
        } else {
            self.registers.get(register).cloned().flatten()
        }
    }
    pub(super) fn uniform(&self, register: usize) -> Value {
        if register == 63 {
            Some(ScalarExpr::constant(0))
        } else {
            self.uniforms.get(register).cloned().flatten()
        }
    }
    pub(super) fn merge(&mut self, other: &Self) -> (bool, Rebinding, Rebinding) {
        let old_values = self.current_values();
        let mut changed = self.sampled.merge(&other.sampled);
        if let Some(sources) = &mut self.image_sources {
            if let Some(incoming) = &other.image_sources {
                changed |= sources.merge(incoming);
            } else {
                changed |= sources.merge(&handles::Sources::default());
            }
        }
        changed |= self
            .registers
            .update_pairs(&other.registers, ranges::merge_value);
        changed |= self
            .uniforms
            .update_pairs(&other.uniforms, ranges::merge_value);
        for (left, right) in self
            .predicates
            .iter_mut()
            .flatten()
            .zip(other.predicates.iter().flatten())
        {
            if let Some(value) = ranges::merge_value(left, right) {
                *left = value;
                changed = true;
            }
        }
        let mut prior = self.rebindings_from(&old_values.registers, &old_values.uniforms);
        let mut incoming = self.rebindings_from(&other.registers, &other.uniforms);
        changed |= self.merge_reached(&other.reached, &mut prior, &mut incoming);
        (changed, prior, incoming)
    }
    fn read(&self, register: u32, uniform: bool) -> Value {
        if uniform {
            self.uniform(register as usize)
        } else {
            self.register(register as usize)
        }
    }
    fn write(&mut self, dest: Dest, value: Value) {
        if let Some(sources) = &mut self.image_sources {
            sources.write(dest, None);
        }
        match dest {
            Dest::Reg(register) if register < 255 => {
                self.registers.set(usize::from(register), value)
            }
            Dest::Ur(register) if register < 63 => self.uniforms.set(usize::from(register), value),
            _ => {}
        }
    }
    fn clear(&mut self, start: u32, count: u32, uniform: bool) {
        for register in start
            ..start
                .saturating_add(count)
                .min(if uniform { 63 } else { 255 })
        {
            self.write(
                if uniform {
                    Dest::Ur(register as u8)
                } else {
                    Dest::Reg(register as u8)
                },
                None,
            );
        }
    }
    fn operand(&self, operand: Operand) -> Value {
        if operand.abs {
            return None;
        }
        let value = match operand.val {
            Val::Reg(reg) => self.register(usize::from(reg)),
            Val::Ur(reg) => self.uniform(usize::from(reg)),
            Val::Imm(value) => Some(ScalarExpr::constant(value)),
            Val::CBuf { bank, byte } => ScalarExpr::cbuf(u8::try_from(bank).ok()?, byte),
        };
        if operand.neg { negate(value) } else { value }
    }
    fn source(&self, word: Word, slot: u32) -> Value {
        self.operand(crate::decode::source(word, slot, false).ok()?)
    }
    fn special(id: u32) -> Value {
        use ScalarBuiltin::*;
        match id {
            0 => Some(ScalarExpr::builtin(Lane)),
            33..=35 => Some(ScalarExpr::builtin(Local((id - 33) as u8))),
            37..=39 => Some(ScalarExpr::builtin(Group((id - 37) as u8))),
            32 => {
                let y = binary(
                    ScalarOp::Shl,
                    Some(ScalarExpr::builtin(Local(1))),
                    Some(ScalarExpr::constant(16)),
                );
                let z = binary(
                    ScalarOp::Shl,
                    Some(ScalarExpr::builtin(Local(2))),
                    Some(ScalarExpr::constant(26)),
                );
                binary(
                    ScalarOp::Or,
                    Some(ScalarExpr::builtin(Local(0))),
                    binary(ScalarOp::Or, y, z),
                )
            }
            _ => None,
        }
    }

    /// Pointer transfer consumes pre-step scalar facts; call this afterwards.
    pub(super) fn execute(&mut self, index: usize, word: Word, instruction: &Inst) -> [u8; 2] {
        let copied = self
            .image_sources
            .as_ref()
            .and_then(|sources| sources.copied(word, instruction));
        let written = self.predicate_step(word, instruction);
        self.transfer(index, word, instruction);
        if let Some((dest, value)) = copied
            && let Some(sources) = &mut self.image_sources
        {
            sources.write(dest, Some(value));
        }
        written
    }

    fn transfer(&mut self, index: usize, word: Word, instruction: &Inst) {
        match *instruction {
            Inst::Native { .. } => self.native_step(index, word),
            Inst::ZeroRegs { dest, count, .. } => {
                for reg in u32::from(dest)..(u32::from(dest) + u32::from(count)).min(255) {
                    self.write(Dest::Reg(reg as u8), Some(ScalarExpr::constant(0)));
                }
            }
            Inst::Special { dest, id, .. } => self.write(dest, Self::special(id)),
            Inst::Alu {
                dest,
                op,
                a,
                b,
                c,
                scale,
                sat,
                ..
            } => {
                let unary_modified = a.abs || a.neg;
                let binary_modified = unary_modified || b.abs || b.neg;
                let (a, b, c) = (self.operand(a), self.operand(b), self.operand(c));
                let value = match op {
                    Alu::IAdd => binary(ScalarOp::Add, a, b),
                    Alu::IMulAdd => binary(ScalarOp::Add, binary(ScalarOp::Mul, a, b), c),
                    Alu::Shl | Alu::Shr | Alu::Sar
                        if b.as_ref()
                            .and_then(ScalarExpr::as_constant)
                            .is_some_and(|n| n < 32) =>
                    {
                        let op = match op {
                            Alu::Shl => ScalarOp::Shl,
                            Alu::Shr => ScalarOp::Shr,
                            _ => ScalarOp::Sar,
                        };
                        binary(op, a, b)
                    }
                    Alu::Lop3 { lut } => native::logic(lut, a, b, c),
                    Alu::IAbs => a.and_then(ScalarExpr::signed_abs),
                    Alu::I2F(format)
                        if !unary_modified
                            && format.width == 32
                            && format.shift == 0
                            && !format.half
                            && matches!(format.rounding, ConversionRound::Trunc) =>
                    {
                        a.and_then(|value| ScalarExpr::int_to_float_rz(value, format.signed))
                    }
                    Alu::F2I(format)
                        if !unary_modified
                            && format.width == 32
                            && format.half_high.is_none()
                            && matches!(format.rounding, ConversionRound::Trunc) =>
                    {
                        a.and_then(|value| {
                            ScalarExpr::float_to_int_rz(value, format.signed, format.flush)
                        })
                    }
                    Alu::FMul if !binary_modified && scale == 4 && !sat => {
                        if let Some(factor) = b.as_ref().and_then(ScalarExpr::as_constant) {
                            a.and_then(|value| ScalarExpr::multiply_positive_float(value, factor))
                        } else if let Some(factor) = a.as_ref().and_then(ScalarExpr::as_constant) {
                            b.and_then(|value| ScalarExpr::multiply_positive_float(value, factor))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                self.write(dest, value);
            }
            Inst::Sel {
                dest,
                a,
                b,
                floating,
                cond,
                ..
            } => {
                let (a, b) = if floating && (a.abs || a.neg || b.abs || b.neg) {
                    (None, None)
                } else {
                    (self.operand(a), self.operand(b))
                };
                let repeated = !self.sampled.insert(index);
                let condition = self.predicate(cond);
                let value = if let Some(condition) = condition {
                    a.zip(b)
                        .and_then(|(a, b)| ScalarExpr::conditional(condition, a, b))
                } else if a
                    .as_ref()
                    .zip(b.as_ref())
                    .is_some_and(|(a, b)| a.same_value(b))
                {
                    a
                } else if repeated {
                    None
                } else {
                    a.zip(b).and_then(|(a, b)| {
                        u32::try_from(index)
                            .ok()
                            .and_then(|site| ScalarExpr::select(site, a, b))
                    })
                };
                self.write(dest, value);
            }
            Inst::CBufLoad {
                dest,
                bank,
                byte,
                words,
                index,
                ..
            } => {
                let offset =
                    index.map_or(Some(0), |reg| self.uniform(usize::from(reg))?.as_constant());
                for part in 0..u32::from(words) {
                    let value = offset
                        .and_then(|offset| byte.checked_add(offset)?.checked_add(part * 4))
                        .and_then(|byte| ScalarExpr::cbuf(u8::try_from(bank).ok()?, byte));
                    self.write(Dest::Ur(dest.saturating_add(part as u8)), value);
                }
            }
            Inst::Ldc {
                dest,
                addr,
                bank,
                offset,
                words,
                flat,
                ..
            } => {
                let displacement = self
                    .register(usize::from(addr))
                    .and_then(|v| v.as_constant())
                    .map(|v| v.wrapping_add(offset as u32));
                for part in 0..u32::from(words) {
                    let value = displacement.and_then(|byte| {
                        let byte = byte.checked_add(part * 4)?;
                        let (bank, byte) = if flat {
                            (byte >> 16, byte & 65535)
                        } else {
                            (bank, byte)
                        };
                        ScalarExpr::cbuf(u8::try_from(bank).ok()?, byte)
                    });
                    self.write(Dest::Reg(dest.saturating_add(part as u8)), value);
                }
            }
            Inst::Nop
            | Inst::Branch { .. }
            | Inst::Indirect { .. }
            | Inst::Exit { .. }
            | Inst::Kill { .. }
            | Inst::Barrier
            | Inst::SetPred { .. }
            | Inst::R2p { .. }
            | Inst::Plop { .. }
            | Inst::AttrStore { .. }
            | Inst::Mem { store: true, .. }
            | Inst::Local { store: true, .. } => {}
            Inst::Mem { data, words, .. } | Inst::Local { data, words, .. } => {
                self.clear(data.into(), words.into(), false)
            }
            Inst::AttrLoad { dest, count, .. } => self.clear(dest.into(), count.into(), false),
            Inst::Vote { dest, .. } => self.write(dest, None),
            Inst::P2r { dest, uniform, .. } | Inst::Prmt { dest, uniform, .. } => {
                self.clear(dest.into(), 1, uniform)
            }
            Inst::Ipa { dest, .. }
            | Inst::Swz { dest, .. }
            | Inst::Shuffle { dest, .. }
            | Inst::Transpose { dest, .. } => self.clear(dest.into(), 1, false),
            Inst::Atom { dest, .. } => self.clear(dest.into(), 2, false),
            _ => {
                self.registers.clear();
                self.uniforms.clear();
                if let Some(sources) = &mut self.image_sources {
                    *sources = Default::default();
                }
            }
        }
    }
}

// Exact instruction membership copied with each scalar CFG state.
// Instruction indices share one immutable source's dense index domain.
// Insert/union always leave the last word nonzero, so vector equality is set
// equality; padding never creates a spurious fixed-point change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Sampled(Vec<u64>);

impl Sampled {
    fn insert(&mut self, instruction: usize) -> bool {
        let word = instruction / 64;
        let mask = 1u64 << (instruction % 64);
        if word >= self.0.len() {
            self.0.resize(word + 1, 0);
        }
        let fresh = self.0[word] & mask == 0;
        self.0[word] |= mask;
        fresh
    }

    fn merge(&mut self, other: &Self) -> bool {
        let mut changed = self.0.len() < other.0.len();
        if changed {
            self.0.resize(other.0.len(), 0);
        }
        for (left, right) in self.0.iter_mut().zip(&other.0) {
            changed |= *left & *right != *right;
            *left |= *right;
        }
        changed
    }
}
