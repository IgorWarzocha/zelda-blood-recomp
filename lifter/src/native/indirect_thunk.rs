//! A selected same-object import thunk. Only the cell address is static;
//! loading the current target is guest work and remains faultable.
use super::{
    a64::ir::{Expr, Insn, Stmt},
    emit::Emitter,
};
use cranelift_codegen::ir::{FuncRef, InstBuilder, MemFlagsData, Value, types};
use std::{collections::BTreeMap, mem::offset_of};

#[derive(Clone, Copy)]
pub(crate) struct IndirectThunk {
    cell: u64,
}

impl IndirectThunk {
    pub(crate) fn prove(insns: &BTreeMap<u64, Insn>) -> Option<Self> {
        if insns.len() != 4 {
            return None;
        }
        let mut iter = insns.values();
        let adrp = iter.next()?;
        let load = iter.next()?;
        let add = iter.next()?;
        let branch = iter.next()?;
        const IMM12: u32 = 0xfff << 10;
        // ADRP x16; LDR x17,[x16,#off]; ADD x16,x16,#off; BR x17.
        // The two immediates must denote the same byte offset. In
        // particular, ADD must not use its optional page shift.
        if load.addr != adrp.addr + 4
            || add.addr != load.addr + 4
            || branch.addr != add.addr + 4
            || adrp.word & 0x9f00_001f != 0x9000_0010
            || load.word & !IMM12 != 0xf940_0211
            || add.word & !IMM12 != 0x9100_0210
            || branch.word != 0xd61f_0220
        {
            return None;
        }
        let [Stmt::SetReg(16, Expr::Const(page))] = adrp.stmts.as_slice() else {
            return None;
        };
        let offset = ((load.word & IMM12) >> 10) * 8;
        if (add.word & IMM12) >> 10 != offset {
            return None;
        }
        Some(Self {
            cell: page.wrapping_add(u64::from(offset)),
        })
    }
}

impl Emitter<'_, '_> {
    /// The caller has already published the thunk PC, LR and dirty state.
    /// Both edges share its ordinary dispatch and full reload: the selected
    /// PC is either the admitted thunk's live target or the untouched thunk.
    pub(super) fn select_thunk_target(
        &mut self,
        thunk_pc: Value,
        thunk: IndirectThunk,
        admit: FuncRef,
    ) {
        let probe = self.b.ins().call(admit, &[thunk_pc]);
        let admitted = self.b.inst_results(probe)[0];
        let fast = self.b.create_block();
        let dispatch = self.b.create_block();
        self.b.ins().brif(admitted, fast, &[], dispatch, &[]);
        self.b.switch_to_block(fast);
        let cell = self.iconst(thunk.cell);
        let target = self.b.ins().load(types::I64, MemFlagsData::new(), cell, 0);
        // Like the standalone native core, commit x16, x17 and PC only
        // after the load succeeds. The original BL is the only LR write.
        let x = offset_of!(cpu::Cpu, x) as i32;
        let pc = offset_of!(cpu::Cpu, pc) as i32;
        for (value, at) in [(cell, x + 16 * 8), (target, x + 17 * 8), (target, pc)] {
            self.b
                .ins()
                .store(MemFlagsData::trusted(), value, self.cpu, at);
        }
        self.b.ins().jump(dispatch, &[]);
        self.b.switch_to_block(dispatch);
    }
}
