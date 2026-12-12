//! Complete production inventory lets summaries refer to same-object cores
//! before their definitions. Diagnostic emission only proves defined cores.
use super::{NativeCompiler, leaf};
use cranelift_codegen::ir::{AbiParam, Signature, types};
use cranelift_module::{FuncId, Linkage, Module};
use std::sync::Arc;

impl<M: Module> NativeCompiler<M> {
    pub fn close_game_summaries(&mut self) -> Result<(), String> {
        let graph = std::mem::take(&mut self.summaries);
        for (entry, depth) in graph.closed_order() {
            let sig = core_signature(&self.module, true, false);
            let function = declare_core(&mut self.module, entry, &sig)?;
            Arc::make_mut(&mut self.leaves).insert(entry, leaf::Leaf { function, depth });
        }
        Ok(())
    }
}

pub(super) fn core_signature(module: &impl Module, strict: bool, resumable: bool) -> Signature {
    let mut sig = module.make_signature();
    // Resumable shims and the return-twice trampoline pass their selector
    // in EDX/RDX. Ordinary closed and public calls only pass Cpu*.
    sig.params
        .resize(if resumable { 3 } else { 1 }, AbiParam::new(types::I64));
    sig.returns
        .push(AbiParam::new(if strict { types::I64 } else { types::I32 }));
    sig
}

pub(super) fn declare_core(
    module: &mut impl Module,
    entry: u64,
    sig: &Signature,
) -> Result<FuncId, String> {
    module
        .declare_function(&format!("cg_core_{entry:x}"), Linkage::Local, sig)
        .map_err(|e| e.to_string())
}
