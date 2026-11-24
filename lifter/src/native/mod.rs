//! Native object compiler: no C instruction intermediate. Native call frames
//! use the bridge's machine ABI, with stack-bounded external tail dispatch.
mod a64;
mod call_graph;
mod calls;
mod compare;
mod control;
mod coverage;
mod discover;
mod emit;
mod fp_convert;
mod fp_emit;
mod fp_lanes;
mod fp_status_emit;
mod immediates;
mod imports;
mod indirect_thunk;
mod integer;
mod leaf;
mod lower;
mod patch;
mod procedure;
mod register_effects;
mod registers;
mod reload;
mod routes;
mod scalar_extra;
mod shim;
mod slice;
mod strict_summaries;
mod suspended;
mod validate;
mod vector_int_emit;
mod vector_lane;
mod vector_memory_emit;
mod vector_reduce;
mod vector_shift_emit;
mod writeback;
pub use call_graph::CallGraph;
pub use control::{Continuations, IndirectTargets};
pub use coverage::RegionCoverage;
pub use discover::{CodeSpace, discover, discover_continuations};
pub use leaf::{direct_call_targets, is_leaf};
pub use patch::{Patch, Projection};
pub use procedure::Procedure;
pub use slice::SliceSite;

use cranelift_codegen::{
    CodegenError, Context,
    ir::{AbiParam, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module, ModuleError};
use cranelift_object::{ObjectBuilder, ObjectModule};
use indirect_thunk::IndirectThunk;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub struct NativeCompiler {
    module: ObjectModule,
    ctx: Context,
    frontend: FunctionBuilderContext,
    dispatch: FuncId,
    svc: FuncId,
    trampoline: FuncId,
    strict: Option<routes::StrictRoutes>,
    leaf_admit: FuncId,
    leaves: BTreeMap<u64, leaf::Leaf>,
    summaries: strict_summaries::Summaries,
    thunks: BTreeMap<u64, IndirectThunk>,
    thunk_sites: Vec<(u64, u64, u64)>,
    source_map: Vec<NativeSourceRange>,
    capture: Option<SliceSite>,
}

/// One interval relative to the actual `cg_core_<entry>` ELF symbol.
#[derive(Clone, Copy, Debug)]
pub struct NativeSourceRange {
    pub start: u32,
    pub end: u32,
    pub guest_pc: u64,
}

impl NativeCompiler {
    /// ISA configuration and object ownership adapted from Kirikae clif.rs
    /// (MIT, Copyright (c) 2026 The Kirikae authors; see LICENSE-Kirikae).
    pub fn new(name: &str) -> Result<Self, String> {
        Self::with_function_sections(name, false)
    }

    pub fn with_function_sections(name: &str, function_sections: bool) -> Result<Self, String> {
        Self::with_isa(name, function_sections, true)
    }

    /// Production objects may be emitted on a different machine from the
    /// gaming desktop. Do not inherit the build host's vector extensions.
    pub fn for_game(name: &str, entries: Vec<u64>) -> Result<Self, String> {
        let mut compiler = Self::with_isa(name, true, false)?;
        compiler.strict = Some(routes::StrictRoutes::new(&mut compiler.module, entries)?);
        Ok(compiler)
    }

    fn with_isa(name: &str, function_sections: bool, host_native: bool) -> Result<Self, String> {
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
        let mut isa =
            cranelift_native::builder_with_options(host_native).map_err(|e| e.to_string())?;
        if !host_native {
            isa.enable("x86-64-v3").map_err(|e| e.to_string())?;
            // The preset enables AVX2/FMA but leaves the independent AVX
            // switch unset. CLIF's fused lowering needs actual AVX enabled.
            isa.enable("has_avx").map_err(|e| e.to_string())?;
        }
        let isa = isa
            .finish(settings::Flags::new(flags))
            .map_err(|e| e.to_string())?;
        let mut object = ObjectBuilder::new(isa, name, cranelift_module::default_libcall_names())
            .map_err(|e| e.to_string())?;
        object.per_function_section(function_sections);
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
            strict: None,
            leaf_admit,
            leaves: BTreeMap::new(),
            summaries: strict_summaries::Summaries::default(),
            thunks: BTreeMap::new(),
            thunk_sites: Vec::new(),
            source_map: Vec::new(),
            capture: None,
        })
    }

    /// Admit only entries already selected for the same native object.
    pub fn consider_indirect_thunk(&mut self, entry: u64, insns: &BTreeMap<u64, a64::ir::Insn>) {
        if let Some(thunk) = IndirectThunk::prove(insns) {
            self.thunks.insert(entry, thunk);
        }
    }

    /// Consume discovery before emission, only for ordinary entries whose
    /// definitions are required in this production object.
    pub fn consider_game_summary(&mut self, entry: u64, insns: &BTreeMap<u64, a64::ir::Insn>) {
        self.summaries.consider(entry, insns);
    }

    pub fn compile(
        &mut self,
        space: &CodeSpace<'_>,
        entry: u64,
        end: u64,
        limit: usize,
    ) -> Result<RegionCoverage, String> {
        let continuations = Continuations::default();
        let insns = discover(space, entry, end, limit)?;
        self.define(entry, &insns, &continuations, &BTreeMap::new(), false, None)
    }

    pub fn compile_continuations(
        &mut self,
        space: &CodeSpace<'_>,
        entry: u64,
        end: u64,
        continuations: &Continuations,
    ) -> Result<RegionCoverage, String> {
        let insns = discover_continuations(space, entry, end, continuations)?;
        let patches = patch::decode(space, continuations)?;
        self.define(entry, &insns, continuations, &patches, true, None)
    }

    pub fn compile_procedure(&mut self, procedure: &Procedure) -> Result<RegionCoverage, String> {
        if self.strict.is_none()
            || self.capture.is_some()
            || procedure
                .entries()
                .iter()
                .any(|pc| self.leaves.contains_key(pc))
        {
            return Err("procedure requires ordinary strict public entry routing".into());
        }
        self.define(
            procedure.entries()[0],
            &procedure.instructions,
            &Continuations::default(),
            &BTreeMap::new(),
            true,
            Some(procedure),
        )
    }

    fn define(
        &mut self,
        entry: u64,
        insns: &BTreeMap<u64, a64::ir::Insn>,
        continuations: &Continuations,
        patches: &BTreeMap<u64, Vec<a64::ir::Insn>>,
        rust_route: bool,
        procedure: Option<&Procedure>,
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
            self.leaves.insert(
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

    /// Private static receipt. The runtime may still decline the live admission.
    pub fn indirect_thunk_sites(&self) -> &[(u64, u64, u64)] {
        &self.thunk_sites
    }

    /// Intervals for the most recently emitted complete-entry native core.
    /// Host instructions with no source location are intentionally absent.
    pub fn last_source_map(&self) -> &[NativeSourceRange] {
        &self.source_map
    }

    pub fn isa_receipt(&self) -> String {
        let isa = self.module.isa();
        let mut flags = isa.isa_flags();
        flags.sort_by_key(|flag| flag.name);
        let mut receipt = format!("triple={} backend={}\n", isa.triple(), isa.name());
        for flag in flags {
            receipt.push_str(&format!("{}={}\n", flag.name, flag.value_string()));
        }
        receipt
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.module.finish().emit().map_err(|e| e.to_string())
    }
}
