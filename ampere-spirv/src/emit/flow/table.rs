//! A bounded indirect branch keeps its executed register and one case body.
use super::*;
use rspirv2::core::inst::OpUnreachable;
use rspirv2::operand::{IdRef, LiteralConst};

impl Gen {
    pub(super) fn source_table_switch(
        &mut self,
        flow: &Flow<'_>,
        index: usize,
        reg: u8,
        cases: &[Case],
        enclosing: Option<&mut loops::LoopExits>,
    ) -> Result<(), Error> {
        if self.shared_branch_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        let raw = self.reg(reg);
        let shift = self.uconst(4);
        let pc = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, raw, shift);
        let labels: Vec<_> = cases.iter().map(|_| self.module.id()).collect();
        let missing = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.switch_u32(
            pc,
            missing,
            cases
                .iter()
                .zip(&labels)
                .map(|(case, &label)| (LiteralConst::from(case.entry as u32), IdRef::from(label)))
                .collect(),
        )?;
        self.module.label_id(missing);
        // The qualified immutable source certificate excludes this value. Do
        // not turn it into one of the real arms if the ABI contract is broken.
        let shift = self.uconst(4);
        let byte = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, pc, shift);
        let address = self.native_widen(byte);
        self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
        self.module.ret();
        let local_merge = enclosing.is_none();
        let mut local = loops::LoopExits::scope(merge);
        let exits = match enclosing {
            Some(exits) => exits,
            None => &mut local,
        };
        for (case, label) in cases.iter().zip(labels) {
            self.module.label_id(label);
            self.forward_nodes(flow, &case.body, Some(&mut *exits))?;
            if case.falls {
                self.module.branch(exits.merge());
            }
        }
        self.module.label_id(merge);
        if !local_merge {
            // Non-tail exits still belong to the enclosing synthetic loop.
            self.module.emit(OpUnreachable);
        }
        Ok(())
    }
}
