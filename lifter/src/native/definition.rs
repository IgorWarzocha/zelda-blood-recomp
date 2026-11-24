//! Lower one complete admitted core without sharing mutable compiler state.
use super::*;
use cranelift_codegen::{
    CodegenError,
    ir::{AbiParam, types},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{Linkage, Module, ModuleError};
use std::collections::BTreeSet;

impl<M: Module> NativeCompiler<M> {
    pub(super) fn define(
        &mut self,
        entry: u64,
        insns: &BTreeMap<u64, a64::ir::Insn>,
        continuations: &Continuations,
        patches: &BTreeMap<u64, Vec<a64::ir::Insn>>,
        rust_route: bool,
        procedure: Option<&Procedure>,
        planned_targets: Option<&[u64]>,
    ) -> Result<RegionCoverage, String> {
        let sites = u32::try_from(continuations.resume_sites(insns).count())
            .map_err(|_| "too many setjmp sites in one entry")?;
        let strict = self.strict.is_some();
        let entry_id = shim::public_entry(&mut self.module, entry)?;
        // The private native core carries a stack-owned suspended-ancestor
        // chain. Public GuestFn entries always start a fresh, empty chain.
        let sig = strict_summaries::core_signature(
            &self.module,
            strict,
            sites != 0 || procedure.is_some(),
        );
        let core = strict_summaries::declare_core(&mut self.module, entry, &sig)?;
        self.ctx.func.signature = sig;
        let bound = self
            .strict
            .as_ref()
            .map(|routes| {
                if let Some(targets) = planned_targets {
                    return routes.declare_targets(&mut self.module, &mut self.ctx.func, targets);
                }
                routes.declare(
                    &mut self.module,
                    &mut self.ctx.func,
                    insns,
                    patches,
                    sites != 0,
                    procedure,
                )
            })
            .transpose()?;
        let dispatch = self
            .module
            .declare_func_in_func(self.dispatch, &mut self.ctx.func);
        let svc = self
            .module
            .declare_func_in_func(self.svc, &mut self.ctx.func);
        let leaf_admit = self
            .module
            .declare_func_in_func(self.leaf_admit, &mut self.ctx.func);
        let special = if continuations.has_special() {
            Some(imports::Special::declare(
                &mut self.module,
                &mut self.ctx.func,
            )?)
        } else {
            None
        };
        let runtime = if rust_route {
            Some(imports::Runtime::declare(
                &mut self.module,
                &mut self.ctx.func,
            )?)
        } else {
            None
        };
        let patch_abi = if !patches.is_empty() || continuations.projection.is_some() {
            Some(imports::Patches::declare(
                &mut self.module,
                &mut self.ctx.func,
                continuations.projection.is_some(),
            )?)
        } else {
            None
        };
        let mut leaves = BTreeMap::new();
        for target in direct_call_targets(insns) {
            if continuations.has_special() {
                break;
            }
            if let Some(leaf) = self.leaves.get(&target) {
                leaves.entry(target).or_insert_with(|| leaf::LeafCall {
                    function: self
                        .module
                        .declare_func_in_func(leaf.function, &mut self.ctx.func),
                    fields: Arc::clone(&leaf.fields),
                });
            }
        }
        let capture = self.define_capture(
            entry,
            insns,
            self.capture.is_some_and(|site| {
                patches.contains_key(&site.pc)
                    || continuations
                        .projection
                        .as_ref()
                        .is_some_and(|p| p.pc == site.pc)
            }),
        )?;
        {
            let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.frontend);
            emit::function(
                &mut b,
                insns,
                continuations,
                special,
                runtime,
                patches,
                patch_abi,
                dispatch,
                svc,
                leaf_admit,
                &leaves,
                &self.thunks,
                bound.as_ref(),
                capture.as_ref(),
                procedure,
            );
            b.seal_all_blocks();
            b.finalize(self.module.target_config());
        }
        self.module
            .define_function(core, &mut self.ctx)
            .map_err(|e| match e {
                ModuleError::Compilation(CodegenError::Verifier(errors)) => {
                    format!("guest entry {entry:#x}: native verifier rejected the core:\n{errors}")
                }
                error => format!("guest entry {entry:#x}: {error}"),
            })?;
        self.source_map.clear();
        if rust_route {
            let compiled = self
                .ctx
                .compiled_code()
                .ok_or("native source map lacks compiled core")?;
            for range in compiled.buffer.get_srclocs_sorted() {
                let loc = range.loc.as_abs();
                if !loc.is_default() && range.start < range.end {
                    self.source_map.push(NativeSourceRange {
                        start: range.start,
                        end: range.end,
                        guest_pc: entry + u64::from(loc.bits()),
                    });
                }
            }
        }
        let trampoline = if sites == 0 {
            self.strict
                .as_ref()
                .map_or(self.trampoline, |routes| routes.trampoline)
        } else {
            let mut sig = self.module.make_signature();
            sig.params.push(AbiParam::new(types::I64));
            self.module
                .declare_function("cg_native_cont_entry", Linkage::Import, &sig)
                .map_err(|e| e.to_string())?
        };
        if let Some(procedure) = procedure {
            shim::define_procedure(&mut self.module, core, trampoline, entry_id, procedure)?;
        } else {
            shim::define(&mut self.module, entry_id, core, trampoline, sites, None)?;
        }
        self.module.clear_context(&mut self.ctx);
        // Register effects only after both native definitions exist. A weak
        // baseline body, an unselected entry or an undeclared future function
        // can never satisfy this proof.
        if !strict
            && !continuations.has_special()
            && let Some(fields) = leaf::Fields::closed(insns, &self.leaves)
        {
            Arc::make_mut(&mut self.leaves).insert(
                entry,
                leaf::Leaf {
                    function: core,
                    fields: Arc::new(fields),
                },
            );
        }
        let mut coverage = coverage::inventory(insns);
        coverage.direct_leaf_calls = direct_call_targets(insns)
            .filter(|target| leaves.get(target).is_some_and(|callee| callee.fields.leaf))
            .count();
        coverage.direct_summary_calls = direct_call_targets(insns)
            .filter(|target| leaves.get(target).is_some_and(|callee| !callee.fields.leaf))
            .count();
        coverage.direct_public_calls = insns
            .values()
            .chain(patches.values().flatten())
            .filter(|insn| {
                continuations.setjmp_target(insn.addr).is_none()
                    && insn.stmts.iter().any(|stmt| match stmt {
                        a64::ir::Stmt::Call(target) => {
                            !leaves.contains_key(target)
                                && !self.thunks.contains_key(target)
                                && bound
                                    .as_ref()
                                    .is_some_and(|r| r.entries.contains_key(target))
                        }
                        _ => false,
                    })
            })
            .count();
        if !self.thunks.is_empty() {
            let variants = insns.values().chain(patches.values().flatten());
            let sites: BTreeSet<_> = variants
                .filter_map(|insn| {
                    insn.stmts.iter().find_map(|stmt| match stmt {
                        a64::ir::Stmt::Call(target)
                            if self.thunks.contains_key(target)
                                && !leaves.contains_key(target)
                                && continuations.setjmp_target(insn.addr).is_none() =>
                        {
                            Some((entry, insn.addr, *target))
                        }
                        _ => None,
                    })
                })
                .collect();
            coverage.direct_thunk_calls = sites.len();
            self.thunk_sites.extend(sites);
        }
        Ok(coverage)
    }
}
