//! Native object compiler: no C intermediate. The first capability tier is
//! closed leaf regions; unsupported complete entries stay on the baseline.
mod a64;
mod discover;
mod emit;
mod immediates;
mod integer;
mod validate;
pub use discover::{CodeSpace, discover};

use cranelift_codegen::{
    Context,
    ir::{AbiParam, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

pub struct NativeCompiler {
    module: ObjectModule,
    ctx: Context,
    frontend: FunctionBuilderContext,
}

impl NativeCompiler {
    /// ISA configuration and object ownership adapted from Kirikae clif.rs
    /// (MIT, Copyright (c) 2026 The Kirikae authors; see LICENSE-Kirikae).
    pub fn new(name: &str) -> Result<Self, String> {
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").map_err(|e| e.to_string())?;
        flags.set("is_pic", "true").map_err(|e| e.to_string())?;
        let isa = cranelift_native::builder()
            .map_err(|e| e.to_string())?
            .finish(settings::Flags::new(flags))
            .map_err(|e| e.to_string())?;
        let object = ObjectBuilder::new(isa, name, cranelift_module::default_libcall_names())
            .map_err(|e| e.to_string())?;
        let module = ObjectModule::new(object);
        let ctx = module.make_context();
        Ok(Self {
            module,
            ctx,
            frontend: FunctionBuilderContext::new(),
        })
    }

    pub fn compile(
        &mut self,
        space: &CodeSpace<'_>,
        entry: u64,
        end: u64,
        limit: usize,
    ) -> Result<usize, String> {
        let insns = discover(space, entry, end, limit)?;
        self.ctx.func.signature = self.module.make_signature();
        self.ctx
            .func
            .signature
            .params
            .push(AbiParam::new(types::I64));
        let id = self
            .module
            .declare_function(
                &format!("__wrap_f_{entry:x}"),
                Linkage::Export,
                &self.ctx.func.signature,
            )
            .map_err(|e| e.to_string())?;
        {
            let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.frontend);
            emit::function(&mut b, &insns);
            b.seal_all_blocks();
            b.finalize(self.module.target_config());
        }
        self.module
            .define_function(id, &mut self.ctx)
            .map_err(|e| e.to_string())?;
        self.module.clear_context(&mut self.ctx);
        Ok(insns.len())
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.module.finish().emit().map_err(|e| e.to_string())
    }
}
