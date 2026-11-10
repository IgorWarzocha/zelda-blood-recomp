//! Register host addresses before the loader writes symbol relocations.

use host_cb::{HostEntry, HostRegistry};
use rt_module::{GuestAddr, HostSymbol, RelocationBindings};

use crate::callbacks;
use crate::fault::BootFault;

#[derive(Clone, Copy)]
pub(crate) struct Rtld {
    pub ready: u64,
    pub inits: u64,
    pub finis: u64,
}

pub(crate) struct Bindings {
    pub registry: HostRegistry,
    pub rtld: Rtld,
    overrides: Vec<HostSymbol<'static>>,
}

impl Bindings {
    pub fn new(entries: &[HostEntry]) -> Result<Self, BootFault> {
        let registry = HostRegistry::new();
        let mut overrides = Vec::with_capacity(entries.len());
        for entry in entries {
            if overrides
                .iter()
                .any(|binding: &HostSymbol<'_>| binding.name == entry.name)
            {
                return Err(BootFault::DuplicateOverride { name: entry.name });
            }
            let address = registry
                .register(entry.name, entry.function)
                .map_err(BootFault::Host)?;
            overrides.push(HostSymbol {
                name: entry.name,
                address: GuestAddr::new(address.get().get()),
            });
        }
        let rtld = Rtld {
            ready: registry
                .register("<rtld loader_ready>", callbacks::loader_ready)
                .map_err(BootFault::Host)?
                .get()
                .get(),
            inits: registry
                .register("<rtld module_inits>", callbacks::module_inits)
                .map_err(BootFault::Host)?
                .get()
                .get(),
            finis: registry
                .register("<rtld module_finis>", callbacks::module_finis)
                .map_err(BootFault::Host)?
                .get()
                .get(),
        };
        Ok(Self {
            registry,
            rtld,
            overrides,
        })
    }

    pub fn relocations(&self) -> RelocationBindings<'_> {
        RelocationBindings {
            overrides: &self.overrides,
            observers: &[],
        }
    }
}
