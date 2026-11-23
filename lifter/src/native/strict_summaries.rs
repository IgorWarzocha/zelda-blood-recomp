//! Complete production inventory lets summaries refer to same-object cores
//! before their definitions. Diagnostic emission only proves defined cores.
use super::{CallGraph, NativeCompiler, a64::ir::Insn, leaf};
use cranelift_codegen::ir::{AbiParam, Signature, types};
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Summaries {
    graph: CallGraph,
    local: BTreeMap<u64, leaf::Fields>,
}

impl Summaries {
    pub fn consider(&mut self, entry: u64, insns: &BTreeMap<u64, Insn>) {
        if leaf::closed_body(insns) {
            self.graph
                .insert_closed(entry, leaf::direct_call_targets(insns).collect());
            self.local.insert(entry, leaf::Fields::new(insns));
        }
    }
}

impl NativeCompiler {
    pub fn close_game_summaries(&mut self) -> Result<(), String> {
        let Summaries { graph, mut local } = std::mem::take(&mut self.summaries);
        for entry in graph.closed_order() {
            let mut fields = local.remove(&entry).unwrap();
            for target in graph.targets(entry) {
                fields.include(&self.leaves[&target].fields);
            }
            let sig = core_signature(&self.module, true, false);
            let function = declare_core(&mut self.module, entry, &sig)?;
            self.leaves.insert(
                entry,
                leaf::Leaf {
                    function,
                    fields: Arc::new(fields),
                },
            );
        }
        Ok(())
    }
}

pub(super) fn core_signature(module: &ObjectModule, strict: bool, resumable: bool) -> Signature {
    let mut sig = module.make_signature();
    sig.params
        .resize(if resumable { 3 } else { 2 }, AbiParam::new(types::I64));
    sig.returns
        .push(AbiParam::new(if strict { types::I64 } else { types::I32 }));
    sig
}

pub(super) fn declare_core(
    module: &mut ObjectModule,
    entry: u64,
    sig: &Signature,
) -> Result<FuncId, String> {
    module
        .declare_function(&format!("cg_core_{entry:x}"), Linkage::Local, sig)
        .map_err(|e| e.to_string())
}
