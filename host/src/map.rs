//! Reserve the guest map and copy each sealed image to its base.

use memory::{AddressSpace, GuestAddr, ModuleImage, Range};
use rt_module::LoadedModule;
use std::sync::{Arc, Mutex};

use crate::error::Error;

/// The host and kernel access the same identity-mapped guest address space.
pub type SharedSpace = Arc<Mutex<AddressSpace>>;

/// `mem_init` for these modules, then the loader's commit and read-only seal.
pub fn map_modules(loaded: &[LoadedModule]) -> Result<SharedSpace, Error> {
    let mut ranges = Vec::with_capacity(loaded.len());
    for module in loaded {
        ranges.push(Range {
            base: GuestAddr::new(module.module.base.get()),
            size: module.module.size,
        });
    }
    let mut space = AddressSpace::unreserved();
    space.reserve(&ranges, None, 0).map_err(Error::Memory)?;
    for module in loaded {
        let record = &module.module;
        let image = ModuleImage {
            name: record.name.as_str(),
            base: GuestAddr::new(record.base.get()),
            size: record.size,
            text_end: record.text_end,
            data_off: record.data_off,
        };
        space
            .install_image(image, module.image())
            .map_err(Error::Memory)?;
    }
    Ok(Arc::new(Mutex::new(space)))
}
