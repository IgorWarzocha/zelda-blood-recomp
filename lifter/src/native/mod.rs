//! Native object compiler: no C instruction intermediate. Native call frames
//! use the C continuation ABI, with stack-bounded external tail dispatch.
mod a64;
mod call_graph;
mod calls;
mod compare;
mod coverage;
mod discover;
mod emit;
mod immediates;
mod integer;
mod leaf;
mod registers;
mod scalar_extra;
mod shim;
mod suspended;
mod validate;
mod writeback;
pub use call_graph::CallGraph;
pub use coverage::RegionCoverage;
pub use discover::{CodeSpace, discover};
pub use leaf::{direct_call_targets, is_leaf};

use cranelift_codegen::{
    Context,
    ir::{AbiParam, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use std::{collections::BTreeMap, sync::Arc};

pub struct NativeCompiler {
    module: ObjectModule,
    ctx: Context,
    frontend: FunctionBuilderContext,
    dispatch: FuncId,
    svc: FuncId,
    trampoline: FuncId,
    leaf_admit: FuncId,
    leaves: BTreeMap<u64, leaf::Leaf>,
}

impl NativeCompiler {
    /// ISA configuration and object ownership adapted from Kirikae clif.rs
    /// (MIT, Copyright (c) 2026 The Kirikae authors; see LICENSE-Kirikae).
    pub fn new(name: &str) -> Result<Self, String> {
        if std::env::consts::ARCH != "x86_64" || std::env::consts::OS != "linux" {
            return Err("native GuestFn shim requires Linux x86-64 SysV".into());
        }
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").map_err(|e| e.to_string())?;
        flags.set("is_pic", "true").map_err(|e| e.to_string())?;
        flags
            .set("preserve_frame_pointers", "true")
            .map_err(|e| e.to_string())?;
        // Guest memory can change on another guest core. Keep every guest
        // load/store in place while private Cpu fields live in SSA variables.
        flags
            .set("enable_alias_analysis", "false")
            .map_err(|e| e.to_string())?;
        let isa = cranelift_native::builder()
            .map_err(|e| e.to_string())?
            .finish(settings::Flags::new(flags))
            .map_err(|e| e.to_string())?;
        let object = ObjectBuilder::new(isa, name, cranelift_module::default_libcall_names())
            .map_err(|e| e.to_string())?;
        let mut module = ObjectModule::new(object);
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        let dispatch = module
            .declare_function("rt_dispatch", Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        let trampoline = module
            .declare_function("cg_native_entry", Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        let mut leaf_sig = sig.clone();
        leaf_sig.returns.push(AbiParam::new(types::I32));
        let leaf_admit = module
            .declare_function("cg_native_leaf_admit", Linkage::Import, &leaf_sig)
            .map_err(|e| e.to_string())?;
        sig.params
            .extend([AbiParam::new(types::I32), AbiParam::new(types::I64)]);
        let svc = module
            .declare_function("rt_svc", Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        let ctx = module.make_context();
        Ok(Self {
            module,
            ctx,
            frontend: FunctionBuilderContext::new(),
            dispatch,
            svc,
            trampoline,
            leaf_admit,
            leaves: BTreeMap::new(),
        })
    }

    pub fn compile(
        &mut self,
        space: &CodeSpace<'_>,
        entry: u64,
        end: u64,
        limit: usize,
    ) -> Result<RegionCoverage, String> {
        let insns = discover(space, entry, end, limit)?;
        self.ctx.func.signature = self.module.make_signature();
        self.ctx
            .func
            .signature
            .params
            .push(AbiParam::new(types::I64));
        let entry_id = self
            .module
            .declare_function(
                &format!("f_{entry:x}"),
                Linkage::Export,
                &self.ctx.func.signature,
            )
            .map_err(|e| e.to_string())?;
        // The private native core carries a stack-owned suspended-ancestor
        // chain. Public GuestFn entries always start a fresh, empty chain.
        self.ctx
            .func
            .signature
            .params
            .push(AbiParam::new(types::I64));
        self.ctx
            .func
            .signature
            .returns
            .push(AbiParam::new(types::I32));
        let core = self
            .module
            .declare_function(
                &format!("cg_core_{entry:x}"),
                Linkage::Local,
                &self.ctx.func.signature,
            )
            .map_err(|e| e.to_string())?;
        let dispatch = self
            .module
            .declare_func_in_func(self.dispatch, &mut self.ctx.func);
        let svc = self
            .module
            .declare_func_in_func(self.svc, &mut self.ctx.func);
        let leaf_admit = self
            .module
            .declare_func_in_func(self.leaf_admit, &mut self.ctx.func);
        let mut leaves = BTreeMap::new();
        for target in direct_call_targets(&insns) {
            if let Some(leaf) = self.leaves.get(&target) {
                leaves.entry(target).or_insert_with(|| leaf::LeafCall {
                    function: self
                        .module
                        .declare_func_in_func(leaf.function, &mut self.ctx.func),
                    fields: Arc::clone(&leaf.fields),
                });
            }
        }
        {
            let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.frontend);
            emit::function(&mut b, &insns, dispatch, svc, leaf_admit, &leaves);
            b.seal_all_blocks();
            b.finalize(self.module.target_config());
        }
        self.module
            .define_function(core, &mut self.ctx)
            .map_err(|e| e.to_string())?;
        shim::define(&mut self.module, entry_id, core, self.trampoline)?;
        self.module.clear_context(&mut self.ctx);
        // Register effects only after both native definitions exist. A weak
        // baseline body, an unselected entry or an undeclared future function
        // can never satisfy this proof.
        if let Some(fields) = leaf::Fields::closed(&insns, &self.leaves) {
            self.leaves.insert(
                entry,
                leaf::Leaf {
                    function: core,
                    fields: Arc::new(fields),
                },
            );
        }
        let mut coverage = coverage::inventory(&insns);
        coverage.direct_leaf_calls = direct_call_targets(&insns)
            .filter(|target| leaves.get(target).is_some_and(|callee| callee.fields.leaf))
            .count();
        coverage.direct_summary_calls = direct_call_targets(&insns)
            .filter(|target| leaves.get(target).is_some_and(|callee| !callee.fields.leaf))
            .count();
        Ok(coverage)
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.module.finish().emit().map_err(|e| e.to_string())
    }
}
