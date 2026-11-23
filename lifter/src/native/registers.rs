// SSA register caching adapted from Kirikae clif.rs @
// 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::{
    fp_status::Destination,
    ir::{Expr, Insn, Stmt, SysReg},
};
use super::writeback::CpuFields;
use cranelift_codegen::ir::{Endianness, InstBuilder, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, Variable};
use std::{collections::BTreeMap, mem::offset_of};

pub(super) struct Registers {
    vars: BTreeMap<usize, Variable>,
    packed: BTreeMap<usize, Variable>,
}

impl Registers {
    pub fn field_count(&self) -> usize {
        self.vars.len() + self.packed.len() * 2
    }

    pub fn from_fields(
        b: &mut FunctionBuilder<'_>,
        cpu: Value,
        used: CpuFields,
        candidates: CpuFields,
    ) -> Self {
        let cache = Self::from_values(b, used, candidates);
        cache.reload(b, cpu);
        cache
    }

    pub(super) fn from_values(
        b: &mut FunctionBuilder<'_>,
        mut used: CpuFields,
        candidates: CpuFields,
    ) -> Self {
        let packed = candidates
            .iter()
            .filter(|off| {
                if used.contains(*off) && used.contains(off + 8) {
                    used.remove(*off);
                    used.remove(off + 8);
                    true
                } else {
                    false
                }
            })
            .map(|off| (off, b.declare_var(types::I64X2)))
            .collect();
        let vars = used
            .iter()
            .map(|off| (off, b.declare_var(types::I64)))
            .collect();
        Self { vars, packed }
    }

    pub fn read(&self, b: &mut FunctionBuilder<'_>, off: usize) -> Value {
        if let Some((var, lane)) = self.packed_lane(off) {
            let bits = b.use_var(var);
            return b.ins().extractlane(bits, lane);
        }
        b.use_var(self.vars[&off])
    }

    pub fn write(&self, b: &mut FunctionBuilder<'_>, off: usize, value: Value) -> bool {
        if let Some((var, lane)) = self.packed_lane(off) {
            let old = b.use_var(var);
            let bits = b.ins().insertlane(old, value, lane);
            b.def_var(var, bits);
            true
        } else if let Some(var) = self.vars.get(&off) {
            b.def_var(*var, value);
            true
        } else {
            false
        }
    }

    fn packed_lane(&self, off: usize) -> Option<(Variable, u8)> {
        let low = vector_half_base(off)?;
        Some((*self.packed.get(&low)?, ((off - low) / 8) as u8))
    }

    pub fn is_packed(&self, reg: u8) -> bool {
        self.packed.contains_key(&vector_offset(reg, false))
    }

    pub fn read_vector(&self, b: &mut FunctionBuilder<'_>, reg: u8, wide: bool) -> Value {
        let low = vector_offset(reg, false);
        if let Some(&var) = self.packed.get(&low) {
            let bits = b.use_var(var);
            return if wide { bits } else { clear_upper(b, bits) };
        }
        let lo = self.read(b, low);
        let bits = b.ins().scalar_to_vector(types::I64X2, lo);
        if wide {
            let hi = self.read(b, low + 8);
            b.ins().insertlane(bits, hi, 1)
        } else {
            bits
        }
    }

    pub fn write_vector(&self, b: &mut FunctionBuilder<'_>, reg: u8, upper: bool, bits: Value) {
        let low = vector_offset(reg, false);
        if let Some(&var) = self.packed.get(&low) {
            let bits = if upper {
                // The narrowing producer supplies the new high half in its
                // low lane. Join directly in SIMD and keep old low unchanged.
                let old = b.use_var(var);
                let flags = MemFlagsData::new().with_endianness(Endianness::Little);
                let old = b.ins().bitcast(types::I8X16, flags, old);
                let new = b.ins().bitcast(types::I8X16, flags, bits);
                let mask = b.func.dfg.immediates.push(
                    [0, 1, 2, 3, 4, 5, 6, 7, 16, 17, 18, 19, 20, 21, 22, 23]
                        .as_slice()
                        .into(),
                );
                let bits = b.ins().shuffle(old, new, mask);
                b.ins().bitcast(types::I64X2, flags, bits)
            } else {
                bits
            };
            b.def_var(var, bits);
        } else if upper {
            let value = b.ins().extractlane(bits, 0);
            assert!(self.write(b, low + 8, value));
        } else {
            for lane in 0..2u8 {
                let value = b.ins().extractlane(bits, lane);
                assert!(self.write(b, low + 8 * usize::from(lane), value));
            }
        }
    }

    pub fn flush(&self, b: &mut FunctionBuilder<'_>, cpu: Value, dirty: &CpuFields) {
        for off in dirty.iter() {
            if let Some((var, lane)) = self.packed_lane(off) {
                let base = off - 8 * usize::from(lane);
                if lane == 0 && dirty.contains(base + 8) {
                    let value = b.use_var(var);
                    b.ins()
                        .store(MemFlagsData::trusted(), value, cpu, base as i32);
                    continue;
                }
                if lane == 1 && dirty.contains(base) {
                    continue;
                }
            }
            let value = self.read(b, off);
            b.ins()
                .store(MemFlagsData::trusted(), value, cpu, off as i32);
        }
    }

    pub fn reload(&self, b: &mut FunctionBuilder<'_>, cpu: Value) {
        // A callback or guest callee can change any register. Do not introduce
        // AAPCS64 trust at this shared continuation boundary.
        for (&off, var) in &self.vars {
            let value = b
                .ins()
                .load(types::I64, MemFlagsData::trusted(), cpu, off as i32);
            b.def_var(*var, value);
        }
        for (&off, &var) in &self.packed {
            let value = b
                .ins()
                .load(types::I64X2, MemFlagsData::trusted(), cpu, off as i32);
            b.def_var(var, value);
        }
    }

    pub fn reload_fields(&self, b: &mut FunctionBuilder<'_>, cpu: Value, fields: &CpuFields) {
        for off in fields.iter() {
            if let Some((var, lane)) = self.packed_lane(off) {
                let base = off - 8 * usize::from(lane);
                if fields.contains(base + if lane == 0 { 8 } else { 0 }) {
                    if lane == 0 {
                        let bits =
                            b.ins()
                                .load(types::I64X2, MemFlagsData::trusted(), cpu, base as i32);
                        b.def_var(var, bits);
                    }
                } else {
                    let bits = b
                        .ins()
                        .load(types::I64, MemFlagsData::trusted(), cpu, off as i32);
                    self.write(b, off, bits);
                }
            } else if let Some(var) = self.vars.get(&off) {
                let value = b
                    .ins()
                    .load(types::I64, MemFlagsData::trusted(), cpu, off as i32);
                b.def_var(*var, value);
            }
        }
    }
}

pub(super) fn clear_upper(b: &mut FunctionBuilder<'_>, bits: Value) -> Value {
    let zero = b.ins().iconst(types::I64, 0);
    b.ins().insertlane(bits, zero, 1)
}

fn vector_half_base(off: usize) -> Option<usize> {
    let base = offset_of!(cpu::Cpu, v);
    let delta = off.checked_sub(base)?;
    (delta < 32 * 16 && delta % 8 == 0).then_some(base + (delta & !15))
}

/// Choose one representation per register per core. Promote only where
/// a typed consumer genuinely uses both halves of the same register.
pub(super) fn packed_inputs<'a>(insns: impl IntoIterator<Item = &'a Insn>) -> CpuFields {
    let mut offsets = CpuFields::default();
    for stmt in insns.into_iter().flat_map(|insn| &insn.stmts) {
        let mut take = |reg| {
            offsets.insert(vector_offset(reg, false));
        };
        match stmt {
            Stmt::VectorInt(plan) => {
                for input in [Some(plan.left), plan.right, plan.acc]
                    .into_iter()
                    .flatten()
                {
                    if input.span(plan.count) == (0, 128) {
                        take(input.reg);
                    }
                }
            }
            Stmt::FpToInt(plan) if plan.uses_high() => take(plan.source),
            Stmt::FpFromInt(plan)
                if u16::from(plan.lanes) * if plan.source_wide { 64 } else { 32 } == 128 =>
            {
                if let Expr::V { reg, .. } = plan.source {
                    take(reg);
                }
            }
            Stmt::Fp(plan) if plan.lanes * (if plan.wide { 64 } else { 32 }) == 128 => {
                for operand in &plan.operands {
                    let mut low = 0u32;
                    let mut high = 0u32;
                    let halves = if plan.wide { 1 } else { 2 };
                    for lane in operand.iter().flatten() {
                        let mask = if lane.index < halves {
                            &mut low
                        } else {
                            &mut high
                        };
                        *mask |= 1 << lane.reg;
                    }
                    let mut both = low & high;
                    while both != 0 {
                        take(both.trailing_zeros() as u8);
                        both &= both - 1;
                    }
                }
            }
            Stmt::VectorMemory { plan, .. } if plan.full_transfer() => {
                for reg in plan.registers() {
                    take(reg);
                }
            }
            Stmt::VectorTable {
                first,
                count,
                indices,
                keep,
                wide,
            } => {
                for reg in *first..(*first + *count) {
                    take(reg & 31);
                }
                if *wide {
                    take(*indices);
                    if let Some(reg) = keep {
                        take(*reg);
                    }
                }
            }
            Stmt::VectorShuffle {
                sources,
                wide: true,
                ..
            } => {
                for reg in sources {
                    take(*reg);
                }
            }
            _ => {}
        }
    }
    offsets
}

pub(super) fn used_by<'a>(insns: impl IntoIterator<Item = &'a Insn>) -> CpuFields {
    let mut used = CpuFields::default();
    for insn in insns {
        for stmt in &insn.stmts {
            used.extend(written_fields(stmt));
            match stmt {
                Stmt::Let(_, e)
                | Stmt::SetReg(_, e)
                | Stmt::SetSp(e)
                | Stmt::SetNzcv(e)
                | Stmt::SetSysReg(_, e)
                | Stmt::SetV { value: e, .. }
                | Stmt::JumpIf(e, _)
                | Stmt::JumpIndirect(e)
                | Stmt::CallIndirect(e)
                | Stmt::Return(e) => reads(e, &mut used),
                Stmt::Store { addr, value, .. } | Stmt::AtomicStore { addr, value, .. } => {
                    reads(addr, &mut used);
                    reads(value, &mut used);
                }
                Stmt::Service { args, .. } => args.iter().for_each(|e| reads(e, &mut used)),
                Stmt::ZeroPair(addr) => reads(addr, &mut used),
                Stmt::FpCompare(plan) => {
                    used.insert(vector_offset(plan.n, false));
                    if let Some(m) = plan.m {
                        used.insert(vector_offset(m, false));
                    }
                }
                Stmt::FpToInt(plan) => {
                    used.insert(vector_offset(plan.source, false));
                    if plan.uses_high() {
                        used.insert(vector_offset(plan.source, true));
                    }
                }
                Stmt::FpFromInt(plan) => {
                    reads(&plan.source, &mut used);
                    if let Expr::V { reg, .. } = plan.source
                        && u16::from(plan.lanes) * if plan.source_wide { 64 } else { 32 } == 128
                    {
                        used.insert(vector_offset(reg, true));
                    }
                    if !plan.wide || plan.source_wide {
                        used.insert(tls_offset(SysReg::Fpcr));
                    }
                }
                Stmt::Fp(plan) => {
                    used.insert(tls_offset(SysReg::Fpcr));
                    for lane in plan.operands.iter().flatten().flatten() {
                        used.insert(vector_offset(
                            lane.reg,
                            lane.index >= if plan.wide { 1 } else { 2 },
                        ));
                    }
                }
                Stmt::VectorLaneCopy {
                    src, s_index, size, ..
                } => {
                    used.insert(vector_offset(*src, (u16::from(*s_index) << *size) >= 8));
                }
                Stmt::VectorMemory { plan, address } => {
                    reads(address, &mut used);
                    used.extend(plan.fields().map(|(reg, hi)| vector_offset(reg, hi)));
                }
                Stmt::VectorInt(plan) => {
                    for input in [Some(plan.left), plan.right, plan.acc]
                        .into_iter()
                        .flatten()
                    {
                        let (start, end) = input.span(plan.count);
                        if start < 64 {
                            used.insert(vector_offset(input.reg, false));
                        }
                        if end > 64 {
                            used.insert(vector_offset(input.reg, true));
                        }
                    }
                }
                Stmt::VectorTable {
                    first,
                    count,
                    indices,
                    keep,
                    wide,
                } => {
                    for reg in *first..(*first + *count) {
                        used.extend([false, true].map(|hi| vector_offset(reg & 31, hi)));
                    }
                    for reg in std::iter::once(*indices).chain(*keep) {
                        used.insert(vector_offset(reg, false));
                        if *wide {
                            used.insert(vector_offset(reg, true));
                        }
                    }
                }
                Stmt::VectorShuffle { sources, wide, .. } => {
                    for reg in sources {
                        used.insert(vector_offset(*reg, false));
                        if *wide {
                            used.insert(vector_offset(*reg, true));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    used
}

pub(super) fn written_fields(stmt: &Stmt) -> impl Iterator<Item = usize> {
    let primary = match stmt {
        Stmt::SetReg(n, _) => Some(offset_of!(cpu::Cpu, x) + *n as usize * 8),
        Stmt::SetSp(_) => Some(offset_of!(cpu::Cpu, sp)),
        Stmt::SetNzcv(_) | Stmt::FpCompare(_) => Some(offset_of!(cpu::Cpu, nzcv)),
        Stmt::SetSysReg(reg, _) => Some(tls_offset(*reg)),
        Stmt::SetV { reg, hi, .. } => Some(vector_offset(*reg, *hi)),
        Stmt::VectorLaneCopy {
            dst, d_index, size, ..
        } => Some(vector_offset(*dst, (u16::from(*d_index) << *size) >= 8)),
        Stmt::SetPackedV { reg, .. } => Some(vector_offset(*reg, true)),
        Stmt::FpToInt(plan) => match plan.destination {
            Destination::General(n) if n != 31 => {
                Some(offset_of!(cpu::Cpu, x) + usize::from(n) * 8)
            }
            Destination::Vector(n) => Some(vector_offset(n, true)),
            _ => None,
        },
        _ => None,
    };
    primary
        .into_iter()
        .chain(match stmt {
            Stmt::SetPackedV { reg, upper: false } => Some(vector_offset(*reg, false)),
            Stmt::FpToInt(plan) => match plan.destination {
                Destination::Vector(n) => Some(vector_offset(n, false)),
                _ => None,
            },
            _ => None,
        })
        .chain(
            match stmt {
                Stmt::VectorMemory { plan, .. } if plan.load => Some(*plan),
                _ => None,
            }
            .into_iter()
            .flat_map(|plan| plan.fields().map(|(reg, hi)| vector_offset(reg, hi))),
        )
}

pub(super) fn vector_offset(reg: u8, hi: bool) -> usize {
    offset_of!(cpu::Cpu, v) + reg as usize * 16 + usize::from(hi) * 8
}

pub(super) fn tls_offset(reg: SysReg) -> usize {
    match reg {
        SysReg::TpidrEl0 => offset_of!(cpu::Cpu, tpidr),
        SysReg::TpidrroEl0 => offset_of!(cpu::Cpu, tpidrro),
        SysReg::Fpcr => offset_of!(cpu::Cpu, fpcr),
        SysReg::Fpsr => offset_of!(cpu::Cpu, fpsr),
        _ => unreachable!("validated private CPU register"),
    }
}

fn reads(e: &Expr, used: &mut CpuFields) {
    match e {
        Expr::Reg(n) => {
            used.insert(offset_of!(cpu::Cpu, x) + *n as usize * 8);
        }
        Expr::Sp => {
            used.insert(offset_of!(cpu::Cpu, sp));
        }
        Expr::Nzcv => {
            used.insert(offset_of!(cpu::Cpu, nzcv));
        }
        Expr::V { reg, hi } => {
            used.insert(vector_offset(*reg, *hi));
        }
        Expr::SysReg(reg) => {
            used.insert(tls_offset(*reg));
        }
        Expr::Op(_, args) => {
            for arg in args {
                reads(arg, used);
            }
        }
        Expr::Load { addr, .. } | Expr::AtomicLoad { addr, .. } => reads(addr, used),
        Expr::AtomicRmw { addr, value, .. } => {
            reads(addr, used);
            reads(value, used);
        }
        Expr::AtomicCas {
            addr,
            expected,
            value,
            ..
        } => {
            reads(addr, used);
            reads(expected, used);
            reads(value, used);
        }
        _ => {}
    }
}
