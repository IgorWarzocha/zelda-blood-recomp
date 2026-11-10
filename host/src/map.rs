//! Reserve the guest map and copy each sealed image to its base.

use memory::{AddressSpace, GuestAddr, ModuleImage, Range};
use rt_module::{LayoutEntry, LoadedModule};
use std::sync::{Arc, Mutex};

use crate::error::Error;

/// The host and kernel access the same identity-mapped guest address space.
pub type SharedSpace = Arc<Mutex<AddressSpace>>;

/// Reserve before binding host services; no module bytes are visible yet.
pub fn reserve(layout: &[LayoutEntry]) -> Result<SharedSpace, Error> {
    let mut ranges = Vec::with_capacity(layout.len());
    for module in layout {
        ranges.push(Range {
            base: GuestAddr::new(module.base.get()),
            size: module.size,
        });
    }
    let mut space = AddressSpace::unreserved();
    space.reserve(&ranges, None, 0).map_err(Error::Memory)?;
    Ok(Arc::new(Mutex::new(space)))
}

/// Commit the relocated images and apply each module's read-only seal.
pub fn install(shared: &SharedSpace, loaded: &[LoadedModule]) -> Result<(), Error> {
    let mut space = shared.lock().map_err(|_| {
        Error::Boot(crate::fault::BootFault::Poisoned {
            what: "guest memory",
        })
    })?;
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
    Ok(())
}
