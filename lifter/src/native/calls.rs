//! Guard direct native calls with the live dispatch grant.
use super::emit::Emitter;
use cranelift_codegen::ir::{FuncRef, InstBuilder, Value};

impl Emitter<'_, '_> {
    /// Closed cores can only return normally. Public entries also resolve
    /// their own tails. Both now enter with the complete Cpu state and no
    /// suspended ancestors, including on a nested admission miss.
    pub(super) fn admitted_call(
        &mut self,
        target: Value,
        entry: FuncRef,
        fallback: Option<(FuncRef, FuncRef)>,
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
        self.dispatch_call(dispatch, fallback, target);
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
