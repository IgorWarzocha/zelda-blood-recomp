//! Selective publication for proved, admitted closed native call graphs.
use super::{emit::Emitter, leaf::LeafCall, writeback::CpuFields};
use cranelift_codegen::ir::{FuncRef, InstBuilder, Value};

impl Emitter<'_, '_> {
    pub(super) fn leaf_call(
        &mut self,
        target: Value,
        leaf: &LeafCall,
        admit: FuncRef,
        fallback: Option<(FuncRef, FuncRef)>,
        dispatch: FuncRef,
        dirty: &mut CpuFields,
        reload: Option<CpuFields>,
    ) {
        // Admission cannot enter the host or observe unpublished Cpu fields.
        // An expired grant or override takes the ordinary complete boundary.
        let probe = self.b.ins().call(admit, &[target]);
        let admitted = self.b.inst_results(probe)[0];
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        self.b.set_cold_block(slow);
        self.b.ins().brif(admitted, fast, &[], slow, &[]);

        self.b.switch_to_block(fast);
        let published = dirty.intersection(leaf.fields.used);
        self.registers.flush(self.b, self.cpu, &published);
        let written = reload.map_or(leaf.fields.written, |live| {
            leaf.fields.written.intersection(live)
        });
        if leaf.fields.leaf {
            self.b.ins().call(leaf.function, &[self.cpu, self.context]);
            self.registers.reload_fields(self.b, self.cpu, &written);
        } else {
            let held = dirty.difference(leaf.fields.used);
            let frame = self.suspend(&held);
            self.b.ins().call(leaf.function, &[self.cpu, frame]);
            self.reload_suspended(frame, &written, reload);
        }
        self.b.ins().jump(join, &[]);

        self.b.switch_to_block(slow);
        self.publish_ancestors();
        self.registers.flush(self.b, self.cpu, dirty);
        self.dispatch_call(dispatch, fallback, target);
        self.registers.resume(self.b, self.cpu, reload);
        self.b.ins().jump(join, &[]);

        self.b.switch_to_block(join);
        // Memory is current for the callee's fields on both arms. Native
        // fields proved dead until overwritten need no return-side load.
        // The join still retains the fast arm's unpublished fields.
        *dirty = dirty.difference(leaf.fields.used);
    }

    /// A checked link-bound public entry needs the live admission, but not
    /// another bridge resolver. Full Cpu publication precedes this call.
    pub(super) fn admitted_public_call(
        &mut self,
        target: Value,
        entry: FuncRef,
        gateway: FuncRef,
        admit: FuncRef,
        dispatch: FuncRef,
    ) {
        let probe = self.b.ins().call(admit, &[target]);
        let admitted = self.b.inst_results(probe)[0];
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        self.b.set_cold_block(slow);
        self.b.ins().brif(admitted, fast, &[], slow, &[]);
        self.b.switch_to_block(fast);
        self.b.ins().call(entry, &[self.cpu]);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(slow);
        self.dispatch_call(dispatch, Some((gateway, entry)), target);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    pub(super) fn dispatch_call(
        &mut self,
        dispatch: FuncRef,
        bound: Option<(FuncRef, FuncRef)>,
        expected: Value,
    ) {
        if let Some((gateway, entry)) = bound {
            let entry = self
                .b
                .ins()
                .func_addr(cranelift_codegen::ir::types::I64, entry);
            self.b.ins().call(gateway, &[self.cpu, expected, entry]);
        } else {
            self.b.ins().call(dispatch, &[self.cpu]);
        }
    }
}
