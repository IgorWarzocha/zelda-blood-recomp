//! Partition the lane-varying PC selector without partitioning the guest loop.
use super::*;

pub(super) struct Dispatch<'a> {
    pub guest: &'a Guest,
    pub instructions: &'a [Inst],
    pub plan: &'a crate::blocks::Plan,
    pub regions: &'a [Region<'a>],
    pub labels: Vec<u32>,
    pub successor: &'a [Option<usize>],
    pub pc: u32,
    pub exit: u32,
    pub partition: bool,
}

impl Gen {
    pub(super) fn dispatch_selector(
        &mut self,
        dispatch: &Dispatch<'_>,
        order: &[usize],
        merge: u32,
        missing: u32,
    ) -> Result<(), Error> {
        if dispatch.partition
            && let Some((cut, threshold)) = split(dispatch, order)
        {
            let low = self.module.id();
            let high = self.module.id();
            let threshold = self.uconst(threshold as u32);
            let condition = self
                .module
                .with_id(176, self.bool_ty, &[dispatch.pc, threshold]);
            self.module.selection_merge(merge);
            self.module.branch_cond(condition, low, high);
            for (label, group) in [(low, &order[..cut]), (high, &order[cut..])] {
                self.module.label_id(label);
                let child_merge = self.module.id();
                let child_missing = self.module.id();
                self.dispatch_selector(dispatch, group, child_merge, child_missing)?;
                self.module.branch(merge);
            }
            self.module.label_id(merge);
        } else {
            self.dispatch_leaf(dispatch, order, merge, missing)?;
        }
        Ok(())
    }

    fn dispatch_leaf(
        &mut self,
        dispatch: &Dispatch<'_>,
        order: &[usize],
        merge: u32,
        missing: u32,
    ) -> Result<(), Error> {
        // A direct case successor must immediately follow its predecessor
        // in OpSwitch operand order. Include every original selectable PC.
        let cases: Vec<_> = order
            .iter()
            .flat_map(|&index| {
                let region = &dispatch.regions[index];
                let label = dispatch.labels[index];
                (region.index..region.entry_end).map(move |pc| (pc as u32, label))
            })
            .collect();
        let pc = dispatch.pc;
        self.module.selection_merge(merge);
        self.module.switch(pc, missing, &cases);
        self.module.label_id(missing);
        if self.native.is_some() {
            let shift = self.uconst(4);
            let byte = self.module.with_id(196, self.uint_ty, &[pc, shift]);
            let address = self.native_widen(byte);
            self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
        }
        self.module.ret();
        for &index in order {
            let region = &dispatch.regions[index];
            self.module.label_id(dispatch.labels[index]);
            let (guest, instructions) = (dispatch.guest, dispatch.instructions);
            if let Some(island) = region.island {
                self.dispatch_island(guest, instructions, dispatch.plan, region.index, island)?;
            } else if region.entry_end > region.index + 1 {
                self.dispatch_suffix(guest, instructions, region.index, region.body_end, pc)?;
            } else {
                self.guest_span(guest, instructions, region.index, region.body_end)?;
            }
            if region.island.is_none() && self.shared_branch_barrier.contains(&region.body_end) {
                self.subgroup_shared_barrier();
            }
            if let Some(next) = dispatch.successor[index] {
                self.module.branch(dispatch.labels[next]);
            } else {
                self.term(&region.term, dispatch.exit, merge)?;
            }
        }
        self.module.label_id(merge);
        Ok(())
    }
}

fn split(dispatch: &Dispatch<'_>, order: &[usize]) -> Option<(usize, usize)> {
    // Short switches avoid an extra divergence/rejoin. Require reasonable
    // balance so a sparse or interleaved case set cannot grow a deep tree.
    if order.len() < 24 {
        return None;
    }
    let margin = (order.len() / 4).max(8);
    let mut right_min = vec![usize::MAX; order.len() + 1];
    for (i, &ordinal) in order.iter().enumerate().rev() {
        right_min[i] = right_min[i + 1].min(dispatch.regions[ordinal].index);
    }
    let mut left_end = 0;
    let mut best: Option<(usize, usize)> = None;
    for (i, &ordinal) in order.iter().enumerate() {
        left_end = left_end.max(dispatch.regions[ordinal].entry_end);
        let cut = i + 1;
        let threshold = right_min[cut];
        // One original case (including every interior entry) and its direct
        // successors must never be separated. Keeping case order also keeps
        // the original masks at each body and reconvergence at the loop latch.
        if (margin..=order.len() - margin).contains(&cut)
            && dispatch.successor[ordinal].is_none()
            && left_end <= threshold
            && best.is_none_or(|(old, _)| {
                cut.abs_diff(order.len() / 2) < old.abs_diff(order.len() / 2)
            })
        {
            best = Some((cut, threshold));
        }
    }
    best
}
