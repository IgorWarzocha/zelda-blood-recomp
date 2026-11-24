use crate::{error::Error, fault::BootFault};
use compiled_guest::NativeGuest;
use std::{
    io::{self, Write},
    path::Path,
};

pub const BASE: u64 = 0x7000000000;
pub const MAIN_SHA256: &str = "ca344998b12a1b9c98444162dde46f9f6a53326e6107434bc42dfae2bc4a5eb4";
pub const SDK_SHA256: &str = "3256a316e02a1d7e9349172de7ece03b3771948e85f5a09a6f81651f73e9e9fc";
pub const ENTRIES: [u64; 2] = [BASE + 0xf02e0, BASE + 0xf0860];
const SDK_BASE: u64 = 0x7005200000;
const ORIGINAL_CODE: [(u64, u64); 5] = [
    (BASE + 0xf02e0, BASE + 0xf1788),
    (BASE + 0x348b4a0, BASE + 0x348b608),
    (BASE + 0x3c423f0, BASE + 0x3c42400),
    (SDK_BASE + 0x78f040, SDK_BASE + 0x78f1bc),
    (SDK_BASE + 0x857270, SDK_BASE + 0x857280),
];

pub fn error(detail: impl Into<String>) -> Error {
    Error::Boot(BootFault::Native {
        detail: detail.into(),
    })
}

pub fn qualify(native: &NativeGuest) -> Result<(), Error> {
    // native_load has already verified every complete ExeFS hash, layout and
    // generated-image ABI. rt_module still validates every image patch before
    // mapping/sealing, and no guest can execute before that owner completes.
    // This pins both complete original modules, including the original SDK
    // memmove dependency, and rejects patches in the selected code closure.
    // A build ID, entry PC or short prologue is insufficient.
    if !native
        .expected_hashes()
        .iter()
        .any(|h| h.name == "main" && h.sha256 == MAIN_SHA256)
        || !native
            .expected_hashes()
            .iter()
            .any(|h| h.name == "sdk" && h.sha256 == SDK_SHA256)
        || !native
            .modules()
            .iter()
            .any(|m| m.name == "main" && m.base == BASE)
        || !native
            .modules()
            .iter()
            .any(|m| m.name == "sdk" && m.base == SDK_BASE)
        || native.image_patches().iter().any(|p| {
            ORIGINAL_CODE
                .iter()
                .any(|&(start, end)| start <= p.address && p.address < end)
        })
    {
        return Err(error(
            "Zstd observation does not match the qualified complete original main/SDK code",
        ));
    }
    Ok(())
}

/// Keep the complete admitted source and patch inventory with private bytes.
/// The run's ordinary execution-product/synchronization receipt identifies the
/// loaded native artifact and its original PC map. No executable is rewritten.
pub fn provenance(path: &Path, native: &NativeGuest) -> io::Result<()> {
    let mut out = io::BufWriter::new(super::record::create(path)?);
    writeln!(out, "original-zstd-observation 1")?;
    for hash in native.expected_hashes() {
        writeln!(out, "exefs {} {}", hash.name, hash.sha256)?;
    }
    for module in native.modules() {
        writeln!(
            out,
            "module {} {:#x} {:#x} {}",
            module.name, module.base, module.size, module.function_count
        )?;
    }
    for patch in native.image_patches() {
        writeln!(
            out,
            "image-patch {:#x} {:08x} {:08x}",
            patch.address, patch.original, patch.replacement
        )?;
    }
    out.flush()
}
