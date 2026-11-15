//! Selective publication is confined to a proved, admitted native leaf.
use super::{emit::Emitter, leaf::LeafCall, writeback::Dirty};
use cranelift_codegen::ir::{FuncRef, InstBuilder, Value};

impl Emitter<'_, '_> {
    pub(super) fn leaf_call(
        &mut self,
        target: Value,
        leaf: &LeafCall,
        admit: FuncRef,
        dispatch: FuncRef,
        dirty: &mut Dirty,
    ) {
        // Admission cannot enter the host or observe unpublished Cpu fields.
        // An expired grant or override takes the ordinary complete boundary.
        let probe = self.b.ins().call(admit, &[target]);
        let admitted = self.b.inst_results(probe)[0];
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        self.b.ins().brif(admitted, fast, &[], slow, &[]);

        self.b.switch_to_block(fast);
        let published = dirty.intersection(&leaf.fields.used).copied().collect();
        self.registers.flush(self.b, self.cpu, &published);
        self.b.ins().call(leaf.function, &[self.cpu]);
        self.registers
            .reload_fields(self.b, self.cpu, &leaf.fields.written);
        self.b.ins().jump(join, &[]);

        self.b.switch_to_block(slow);
        self.registers.flush(self.b, self.cpu, dirty);
        self.b.ins().call(dispatch, &[self.cpu]);
        self.registers.reload(self.b, self.cpu);
        self.b.ins().jump(join, &[]);

        self.b.switch_to_block(join);
        // The fallback returned current memory for every field. The union at
        // this join conservatively retains the fast path's unpublished fields.
        dirty.retain(|off| !leaf.fields.used.contains(off));
    }
}
