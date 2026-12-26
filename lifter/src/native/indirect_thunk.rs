//! A proven import thunk. Only the cell address is static; loading the
//! current target is guest work and remains faultable.
use super::{
    a64::ir::{Expr, Insn, Stmt},
    emit::Emitter,
};
use cranelift_codegen::ir::{FuncRef, InstBuilder, MemFlagsData, SourceLoc, Value, types};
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
        if load.addr != adrp.addr + 4 || add.addr != adrp.addr + 8 || branch.addr != adrp.addr + 12
        {
            return None;
        }
        Self::prove_words(adrp, load.word, add.word, branch.word)
    }

    fn prove_words(adrp: &Insn, load: u32, add: u32, branch: u32) -> Option<Self> {
        const IMM12: u32 = 0xfff << 10;
        // ADRP x16; LDR x17,[x16,#off]; ADD x16,x16,#off; BR x17.
        // The two immediates must denote the same byte offset. In
        // particular, ADD must not use its optional page shift.
        if adrp.word & 0x9f00_001f != 0x9000_0010
            || load & !IMM12 != 0xf940_0211
            || add & !IMM12 != 0x9100_0210
            || branch != 0xd61f_0220
        {
            return None;
        }
        let [Stmt::SetReg(16, Expr::Const(page))] = adrp.stmts.as_slice() else {
            return None;
        };
        let offset = ((load & IMM12) >> 10) * 8;
        if (add & IMM12) >> 10 != offset {
            return None;
        }
        Some(Self {
            cell: page.wrapping_add(u64::from(offset)),
        })
    }
}

impl Emitter<'_, '_> {
    /// The caller has already published the thunk PC, LR and dirty state.
    /// Both edges share its ordinary dispatch and continuation: the selected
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
        // Core-relative origins cannot represent a fused foreign guest body.
        // Do not misattribute its cell access to the caller's BL. The static
        // thunk-site receipt relates that BL to the exact original thunk.
        let caller_origin = self.b.srcloc();
        self.b.set_srcloc(SourceLoc::default());
        let cell = self.iconst(thunk.cell);
        let target = self.b.ins().load(types::I64, MemFlagsData::new(), cell, 0);
        // Like the standalone native core, commit x16, x17 and PC only
        // after the load succeeds. The original BL is the only LR write.
        let x = offset_of!(crate::cpu_abi::Cpu, x) as i32;
        let pc = offset_of!(crate::cpu_abi::Cpu, pc) as i32;
        for (value, at) in [(cell, x + 16 * 8), (target, x + 17 * 8), (target, pc)] {
            self.b
                .ins()
                .store(MemFlagsData::trusted(), value, self.cpu, at);
        }
        self.b.ins().jump(dispatch, &[]);
        self.b.set_srcloc(caller_origin);
        self.b.switch_to_block(dispatch);
    }
}
