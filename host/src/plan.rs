//! `nn::init::Start`, `nnMain`, and the per-module `DT_INIT` addresses.

use rt_module::{LoadedModule, SymbolTable};

use crate::fault::BootFault;

/// Itanium name of `nn::init::Start(unsigned long, unsigned long, void (*)(), void (*)(), void (*)())`.
pub const START_SYMBOL: &str = "_ZN2nn4init5StartEmmPFvvES2_S2_";

/// One module whose `DT_INIT` the rtld callback runs.
#[derive(Clone, Copy, Debug)]
pub struct ModuleInit {
    pub name: &'static str,
    pub init: u64,
    pub ctor_flag: u64,
}

/// Addresses guest entry calls.
pub struct Plan {
    pub start: u64,
    pub nnmain: u64,
    pub modules: Vec<ModuleInit>,
}

impl Plan {
    /// Resolve Start, `nnMain`, and each module constructor from the load.
    pub fn from_loaded(modules: &[LoadedModule], symbols: &SymbolTable) -> Result<Self, BootFault> {
        let start = symbols
            .get(START_SYMBOL)
            .ok_or(BootFault::NoSymbol { name: START_SYMBOL })?
            .get();
        let nnmain = symbols
            .get("nnMain")
            .ok_or(BootFault::NoSymbol { name: "nnMain" })?
            .get();
        let mut inits = Vec::with_capacity(modules.len());
        for module in modules {
            let name = module.module.name.as_str();
            let init = module
                .module
                .init
                .ok_or(BootFault::MissingInit { module: name })?
                .get();
            let ctor_flag = module
                .module
                .ctor_flag
                .ok_or(BootFault::MissingFlag { module: name })?
                .get();
            inits.push(ModuleInit {
                name,
                init,
                ctor_flag,
            });
        }
        Ok(Self {
            start,
            nnmain,
            modules: inits,
        })
    }
}

pub(crate) fn label(start: u64, nnmain: u64, modules: &[ModuleInit], pc: u64) -> String {
    if pc == start {
        return "nn::init::Start".to_string();
    }
    if pc == nnmain {
        return "nnMain".to_string();
    }
    for module in modules {
        if pc == module.init {
            return format!("{} DT_INIT", module.name);
        }
    }
    "guest function".to_string()
}
