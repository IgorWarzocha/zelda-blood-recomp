//! Strict ELF bindings are code identity, not authority to execute. Known
//! calls require live admission; unresolved exits retain bridge dispatch.
use super::{
    Procedure,
    a64::ir::{Control, Insn, Stmt},
};
use cranelift_codegen::ir::{AbiParam, FuncRef, Function, types};
use cranelift_module::{FuncId, Linkage, Module};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct StrictRoutes {
    entries: Vec<u64>,
    pub trampoline: FuncId,
    gateway: FuncId,
}

pub(super) struct BoundRoutes {
    pub gateway: FuncRef,
    pub entries: BTreeMap<u64, FuncRef>,
}

impl StrictRoutes {
    pub fn new(module: &mut impl Module, mut entries: Vec<u64>) -> Result<Self, String> {
        entries.sort_unstable();
        if entries.windows(2).any(|w| w[0] == w[1]) {
            return Err("duplicate link-bound guest entry".into());
        }
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        let trampoline = module
            .declare_function("cg_native_route_entry", Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        sig.params.extend([AbiParam::new(types::I64); 2]);
        let gateway = module
            .declare_function("cg_dispatch_bound", Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            entries,
            trampoline,
            gateway,
        })
    }

    pub fn declare(
        &self,
        module: &mut impl Module,
        func: &mut Function,
        insns: &BTreeMap<u64, Insn>,
        patches: &BTreeMap<u64, Vec<Insn>>,
        resumable: bool,
        procedure: Option<&Procedure>,
    ) -> Result<BoundRoutes, String> {
        self.declare_targets(
            module,
            func,
            &Self::targets(insns, patches, resumable, procedure),
        )
    }

    pub fn targets(
        insns: &BTreeMap<u64, Insn>,
        patches: &BTreeMap<u64, Vec<Insn>>,
        resumable: bool,
        procedure: Option<&Procedure>,
    ) -> Vec<u64> {
        let mut targets = BTreeSet::new();
        for insn in insns.values().chain(patches.values().flatten()) {
            targets.extend(insn.stmts.iter().filter_map(|stmt| match stmt {
                Stmt::Call(target) => Some(*target),
                _ => None,
            }));
            if resumable {
                // The continuation frame must survive a returning tail.
                continue;
            }
            let edges = match insn.control() {
                Control::Jump(target) => [Some(target), None],
                Control::JumpIf(target) => [Some(target), Some(insn.next())],
                Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
                    [Some(insn.next()), None]
                }
                _ => [None, None],
            };
            targets.extend(
                edges
                    .into_iter()
                    .flatten()
                    .filter(|pc| !insns.contains_key(pc)),
            );
        }
        if let Some(procedure) = procedure {
            targets.extend(procedure.seam_targets());
        }
        targets.into_iter().collect()
    }

    pub fn plan_targets(&self, module: &mut impl Module, targets: &[u64]) -> Result<(), String> {
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        for &pc in targets {
            if self.entries.binary_search(&pc).is_ok() {
                module
                    .declare_function(&format!("f_{pc:x}"), Linkage::Import, &sig)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn declare_targets(
        &self,
        module: &mut impl Module,
        func: &mut Function,
        targets: &[u64],
    ) -> Result<BoundRoutes, String> {
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        let mut entries = BTreeMap::new();
        for &pc in targets {
            if self.entries.binary_search(&pc).is_ok() {
                let id = module
                    .declare_function(&format!("f_{pc:x}"), Linkage::Import, &sig)
                    .map_err(|e| e.to_string())?;
                entries.insert(pc, module.declare_func_in_func(id, func));
            }
        }
        Ok(BoundRoutes {
            entries,
            gateway: module.declare_func_in_func(self.gateway, func),
        })
    }
}
