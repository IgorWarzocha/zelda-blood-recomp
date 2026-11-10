//! Refuse compiled tables from a different module layout or ExeFS.

use std::path::Path;
use std::sync::Arc;

use compiled_guest::NativeGuest;
use rt_module::LayoutEntry;

use crate::{error::Error, fault::BootFault};

pub(crate) fn open(
    path: &Path,
    exefs: &Path,
    layout: &[LayoutEntry],
) -> Result<Arc<NativeGuest>, Error> {
    // SAFETY: this CLI input is trusted native code built by the compiled-guest
    // builder, not a sandboxed plugin. ABI validation follows dlopen.
    let guest = unsafe { NativeGuest::load(path) }.map_err(|error| fault(error.to_string()))?;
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
    let hashes = guest.expected_hashes();
    for required in ["main", "subsdk0", "sdk", "main.npdm"] {
        if hashes.iter().filter(|hash| hash.name == required).count() != 1 {
            return Err(fault(format!("missing or duplicated {required} hash")));
        }
    }
    for hash in hashes {
        if !["main", "subsdk0", "sdk", "rtld", "main.npdm"].contains(&hash.name.as_str())
            || hash.sha256.len() != 64
            || !hash.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(fault("invalid compiled ExeFS hash metadata"));
        }
        let actual = fs::hash_file(&exefs.join(&hash.name))
            .map_err(|error| fault(format!("cannot verify {}: {error}", hash.name)))?;
        if actual != hash.sha256 {
            return Err(fault(format!(
                "compiled ExeFS hash mismatch: {}",
                hash.name
            )));
        }
    }
    eprintln!(
        "host: compiled guest verified ({} functions)",
        guest
            .modules()
            .iter()
            .map(|module| module.function_count)
            .sum::<u64>()
    );
    Ok(Arc::new(guest))
}

fn fault(detail: impl Into<String>) -> Error {
    Error::Boot(BootFault::Native {
        detail: detail.into(),
    })
}
