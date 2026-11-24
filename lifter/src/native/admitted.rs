//! Compact retained admission. The checked words and membership survive the
//! discovery pass; workers only rehydrate IR, never rediscover reachability.
use super::*;
use cranelift_codegen::ir::{AbiParam, Function, types};
use cranelift_module::{FuncId, Linkage, Module};
use std::borrow::Cow;

pub struct NativeRegion<'a> {
    entry: u64,
    words: Vec<(u32, u32)>,
    controls: &'a Continuations,
    patches: BTreeMap<u64, Vec<a64::ir::Insn>>,
    targets: Vec<u64>,
    sites: u32,
}

pub enum NativeUnit<'a> {
    Region(&'a NativeRegion<'a>),
    Procedure(&'a Procedure),
}

impl NativeRegion<'_> {
    pub fn instruction_count(&self) -> usize {
        self.words.len()
    }

    fn instructions(&self) -> Result<BTreeMap<u64, a64::ir::Insn>, String> {
        self.words
            .iter()
            .map(|&(offset, word)| {
                let pc = self.entry + u64::from(offset);
                discover::route_insn(pc, word).map(|insn| (pc, insn))
            })
            .collect()
    }
}

impl NativeUnit<'_> {
    pub fn entry(&self) -> u64 {
        match self {
            Self::Region(region) => region.entry,
            Self::Procedure(procedure) => procedure.entries()[0],
        }
    }

    pub(super) fn compile<M: Module>(
        &self,
        compiler: &mut NativeCompiler<M>,
    ) -> Result<RegionCoverage, String> {
        match self {
            Self::Region(r) => compiler.define(
                r.entry,
                &r.instructions()?,
                r.controls,
                &r.patches,
                true,
                None,
                Some(&r.targets),
            ),
            Self::Procedure(p) => compiler.compile_procedure(p),
        }
    }

    pub(super) fn plan<M: Module>(
        &self,
        compiler: &mut NativeCompiler<M>,
        final_at: &mut BTreeMap<FuncId, usize>,
        index: usize,
    ) -> Result<(), String> {
        let entry = self.entry();
        let (sites, special, patches, projection, targets) = match self {
            Self::Region(r) => (
                r.sites,
                r.controls.has_special(),
                !r.patches.is_empty(),
                r.controls.projection.is_some(),
                Cow::Borrowed(r.targets.as_slice()),
            ),
            Self::Procedure(p) => (
                0,
                false,
                false,
                false,
                Cow::Owned(routes::StrictRoutes::targets(
                    &p.instructions,
                    &BTreeMap::new(),
                    false,
                    Some(p),
                )),
            ),
        };
        // Preserve serial declaration order and the point where a public
        // binding becomes final. Future public entries must not acquire a
        // different Cranelift colocation promise just because planning is early.
        let public = shim::public_entry(&mut compiler.module, entry)?;
        final_at.insert(public, index);
        let sig = strict_summaries::core_signature(
            &compiler.module,
            true,
            sites != 0 || matches!(self, Self::Procedure(_)),
        );
        strict_summaries::declare_core(&mut compiler.module, entry, &sig)?;
        compiler
            .strict
            .as_ref()
            .ok_or("parallel native emission requires strict routes")?
            .plan_targets(&mut compiler.module, &targets)?;
        let mut func = Function::new();
        if special && compiler.module.get_name("rt_guest_longjmp").is_none() {
            imports::Special::declare(&mut compiler.module, &mut func)?;
        }
        if compiler.module.get_name("cg_guest_cpu_op").is_none() {
            imports::Runtime::declare(&mut compiler.module, &mut func)?;
        }
        if (patches || projection)
            && (compiler.module.get_name("rt_patch_on").is_none()
                || (projection
                    && compiler
                        .module
                        .get_name("rt_scene_projection_phase")
                        .is_none()))
        {
            imports::Patches::declare(&mut compiler.module, &mut func, projection)?;
        }
        if sites != 0 {
            let mut sig = compiler.module.make_signature();
            sig.params.push(AbiParam::new(types::I64));
            compiler
                .module
                .declare_function("cg_native_cont_entry", Linkage::Import, &sig)
                .map_err(|e| e.to_string())?;
        }
        if let Self::Procedure(p) = self {
            for &entry in &p.entries()[1..] {
                let public = shim::public_entry(&mut compiler.module, entry)?;
                final_at.insert(public, index + 1);
            }
        }
        Ok(())
    }
}

impl NativeCompiler {
    pub fn admit_region<'a>(
        &mut self,
        space: &CodeSpace<'_>,
        entry: u64,
        end: u64,
        controls: &'a Continuations,
        ordinary: bool,
        summaries: bool,
    ) -> Result<NativeRegion<'a>, String> {
        let (insns, patches) = discover::admit_continuations(space, entry, end, controls)?;
        if ordinary {
            self.consider_indirect_thunk(entry, &insns);
            if summaries {
                self.consider_game_summary(entry, &insns);
            }
        }
        let sites = u32::try_from(controls.resume_sites(&insns).count())
            .map_err(|_| "too many setjmp sites in one entry")?;
        let targets = routes::StrictRoutes::targets(&insns, &patches, sites != 0, None);
        let words = insns
            .values()
            .map(|insn| {
                u32::try_from(insn.addr - entry)
                    .map(|offset| (offset, insn.word))
                    .map_err(|_| "native region exceeds source-location extent".to_string())
            })
            .collect::<Result<_, _>>()?;
        Ok(NativeRegion {
            entry,
            words,
            controls,
            patches,
            targets,
            sites,
        })
    }
}

impl<M: Module> NativeCompiler<M> {
    pub fn compile_admitted(
        &mut self,
        region: &NativeRegion<'_>,
    ) -> Result<RegionCoverage, String> {
        NativeUnit::Region(region).compile(self)
    }
}
