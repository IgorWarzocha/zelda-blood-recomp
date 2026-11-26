//! Bind the trusted compiled guest to the prepared module layout.

use std::path::Path;

use compiled_guest::NativeGuest;
use rt_module::LayoutEntry;

use crate::{error::Error, fault::BootFault};

pub(crate) fn open(
    path: &Path,
    layout: &[LayoutEntry],
    profile: &Path,
) -> Result<NativeGuest, Error> {
    // SAFETY: this CLI input is trusted native code built by the compiled-guest
    // builder, not a sandboxed plugin. ABI validation follows dlopen.
    let mut guest = unsafe { NativeGuest::load(path) }.map_err(|error| fault(error.to_string()))?;
    if guest.tick_hz() != crate::ticks::HZ {
        return Err(fault("compiled guest counter frequency mismatch"));
    }
    if guest.modules().len() != layout.len() {
        return Err(fault("module count mismatch"));
    }
    for (compiled, loaded) in guest.modules().iter().zip(layout) {
        if compiled.name != loaded.name.as_str()
            || compiled.base != loaded.base.get()
            || compiled.size != loaded.size
            || compiled.function_count == 0
        {
            return Err(fault(format!(
                "compiled {} does not match the prepared layout",
                compiled.name
            )));
        }
    }
    // SAFETY: the initial DSO owner has not been published to workers.
    let headroom = || platform::memory::memory_headroom().map(|p| p.available_bytes);
    unsafe { guest.prepare_hot_text(path, profile, fs::hash_file, headroom) }
        .map_err(|error| fault(error.to_string()))?;
    eprintln!(
        "host: compiled guest layout matched ({} functions)",
        guest
            .modules()
            .iter()
            .map(|module| module.function_count)
            .sum::<u64>()
    );
    Ok(guest)
}

fn fault(detail: impl Into<String>) -> Error {
    Error::Boot(BootFault::Native {
        detail: detail.into(),
    })
}
