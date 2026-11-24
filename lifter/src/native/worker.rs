//! A worker can reference the frozen declaration inventory, never extend it.
//! Only the owner writes ELF sections, in original entry order.
use cranelift_codegen::{
    Context,
    control::ControlPlane,
    ir,
    isa::{OwnedTargetIsa, TargetIsa},
};
use cranelift_module::{
    DataDescription, DataId, FuncId, FuncOrDataId, Linkage, Module, ModuleDeclarations,
    ModuleError, ModuleReloc, ModuleResult,
};
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Frozen {
    isa: OwnedTargetIsa,
    declarations: ModuleDeclarations,
    public_final_at: BTreeMap<FuncId, usize>,
}

impl Frozen {
    pub fn new(
        module: &impl Module,
        isa: OwnedTargetIsa,
        public_final_at: BTreeMap<FuncId, usize>,
    ) -> Result<Arc<Self>, String> {
        let mut declarations = ModuleDeclarations::default();
        for (id, decl) in module.declarations().get_functions() {
            let name = decl.name.as_deref().ok_or("anonymous native function")?;
            let (copied, _) = declarations
                .declare_function(name, decl.linkage, &decl.signature)
                .map_err(|e| e.to_string())?;
            if copied != id {
                return Err("native function declaration order changed".into());
            }
        }
        for (id, decl) in module.declarations().get_data_objects() {
            let name = decl.name.as_deref().ok_or("anonymous native data")?;
            let (copied, _) = declarations
                .declare_data(name, decl.linkage, decl.writable, decl.tls)
                .map_err(|e| e.to_string())?;
            if copied != id {
                return Err("native data declaration order changed".into());
            }
        }
        Ok(Arc::new(Self {
            isa,
            declarations,
            public_final_at,
        }))
    }
}

pub(super) struct Definition {
    function: FuncId,
    alignment: u64,
    bytes: Vec<u8>,
    relocs: Vec<ModuleReloc>,
}

impl Definition {
    pub fn publish(self, module: &mut impl Module) -> Result<(), String> {
        module
            .define_function_bytes(self.function, self.alignment, &self.bytes, &self.relocs)
            .map_err(|e| e.to_string())
    }
}

pub(super) struct WorkerModule {
    frozen: Arc<Frozen>,
    pub definitions: Vec<Definition>,
    unit: usize,
}

impl WorkerModule {
    pub fn begin_unit(&mut self, unit: usize) {
        self.unit = unit;
    }
    pub fn new(frozen: Arc<Frozen>) -> Self {
        Self {
            frozen,
            definitions: Vec::new(),
            unit: 0,
        }
    }
}

impl Module for WorkerModule {
    fn isa(&self) -> &dyn TargetIsa {
        &*self.frozen.isa
    }
    fn declarations(&self) -> &ModuleDeclarations {
        &self.frozen.declarations
    }

    fn declare_func_in_func(&mut self, id: FuncId, func: &mut ir::Function) -> ir::FuncRef {
        let decl = self.declarations().get_function_decl(id);
        let colocated = decl.linkage.is_final()
            && self
                .frozen
                .public_final_at
                .get(&id)
                .is_none_or(|&at| at <= self.unit);
        let signature = func.import_signature(decl.signature.clone());
        let name = func.declare_imported_user_function(ir::UserExternalName {
            namespace: 0,
            index: id.as_u32(),
        });
        func.import_function(ir::ExtFuncData {
            name: ir::ExternalName::user(name),
            signature,
            colocated,
            patchable: false,
        })
    }

    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        signature: &ir::Signature,
    ) -> ModuleResult<FuncId> {
        let Some(FuncOrDataId::Func(id)) = self.get_name(name) else {
            return Err(ModuleError::Undeclared(name.into()));
        };
        let decl = self.declarations().get_function_decl(id);
        if &decl.signature != signature {
            return Err(ModuleError::IncompatibleSignature(
                name.into(),
                decl.signature.clone(),
                signature.clone(),
            ));
        }
        if linkage != Linkage::Import && linkage != decl.linkage {
            return Err(ModuleError::IncompatibleDeclaration(name.into()));
        }
        Ok(id)
    }

    fn declare_data(
        &mut self,
        name: &str,
        linkage: Linkage,
        writable: bool,
        tls: bool,
    ) -> ModuleResult<DataId> {
        let Some(FuncOrDataId::Data(id)) = self.get_name(name) else {
            return Err(ModuleError::Undeclared(name.into()));
        };
        let decl = self.declarations().get_data_decl(id);
        if (linkage != Linkage::Import && linkage != decl.linkage)
            || writable != decl.writable
            || tls != decl.tls
        {
            return Err(ModuleError::IncompatibleDeclaration(name.into()));
        }
        Ok(id)
    }

    fn declare_anonymous_function(&mut self, _: &ir::Signature) -> ModuleResult<FuncId> {
        Err(ModuleError::Undeclared("anonymous worker function".into()))
    }

    fn declare_anonymous_data(&mut self, _: bool, _: bool) -> ModuleResult<DataId> {
        Err(ModuleError::Undeclared("anonymous worker data".into()))
    }

    fn define_function_with_control_plane(
        &mut self,
        function: FuncId,
        ctx: &mut Context,
        control: &mut ControlPlane,
    ) -> ModuleResult<()> {
        // Same backend and relocation conversion as ObjectModule, without
        // retaining its mutable object writer during lowering or optimisation.
        let alignment = u64::from(ctx.compile(self.isa(), control)?.buffer.min_alignment);
        let compiled = ctx.compiled_code().expect("successful native compilation");
        let relocs = compiled
            .buffer
            .relocs()
            .iter()
            .map(|r| ModuleReloc::from_mach_reloc(r, &ctx.func, function))
            .collect();
        let bytes = compiled.buffer.data().to_vec();
        self.definitions.push(Definition {
            function,
            alignment,
            bytes,
            relocs,
        });
        Ok(())
    }

    fn define_function_bytes(
        &mut self,
        function: FuncId,
        alignment: u64,
        bytes: &[u8],
        relocs: &[ModuleReloc],
    ) -> ModuleResult<()> {
        self.definitions.push(Definition {
            function,
            alignment,
            bytes: bytes.to_vec(),
            relocs: relocs.to_vec(),
        });
        Ok(())
    }

    fn define_data(&mut self, _: DataId, _: &DataDescription) -> ModuleResult<()> {
        Err(ModuleError::Undeclared("worker data definition".into()))
    }
}
