//! Native compiler configuration and serial diagnostic entry points.
use super::*;
use cranelift_codegen::{
    ir::{AbiParam, types},
    settings::{self, Configurable},
};
use cranelift_module::{Linkage, Module};
use cranelift_object::ObjectBuilder;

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
        compiler.strict = Some(Arc::new(routes::StrictRoutes::new(
            &mut compiler.module,
            entries,
        )?));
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
        let mut object = ObjectBuilder::new(
            Arc::clone(&isa),
            name,
            cranelift_module::default_libcall_names(),
        )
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
            isa,
            ctx,
            frontend: FunctionBuilderContext::new(),
            dispatch,
            svc,
            trampoline,
            strict: None,
            leaf_admit,
            leaves: Arc::default(),
            summaries: strict_summaries::Summaries::default(),
            thunks: Arc::default(),
            thunk_sites: Vec::new(),
            source_map: Vec::new(),
            capture: None,
        })
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.module.finish().emit().map_err(|e| e.to_string())
    }
}

impl<M: Module> NativeCompiler<M> {
    /// Admit only entries already selected for the same native object.
    pub fn consider_indirect_thunk(&mut self, entry: u64, insns: &BTreeMap<u64, a64::ir::Insn>) {
        if let Some(thunk) = IndirectThunk::prove(insns) {
            Arc::make_mut(&mut self.thunks).insert(entry, thunk);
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
        self.define(
            entry,
            &insns,
            &continuations,
            &BTreeMap::new(),
            false,
            None,
            None,
        )
    }

    pub fn compile_continuations(
        &mut self,
        space: &CodeSpace<'_>,
        entry: u64,
        end: u64,
        continuations: &Continuations,
    ) -> Result<RegionCoverage, String> {
        let (insns, patches) = discover::admit_continuations(space, entry, end, continuations)?;
        self.define(entry, &insns, continuations, &patches, true, None, None)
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
            None,
        )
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
}
