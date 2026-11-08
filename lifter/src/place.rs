//! Image size and module placement.
//!
//! `image_size` is `Nso.size`: the data segment end plus bss, rounded up to
//! 4 KiB. [`place_modules`] hands those sizes to [`layout::place`].

use layout::{ModuleLayout, ModuleName, PresentModule};

use crate::PlaceError;

/// One present module, before its base is chosen.
///
/// `data_off` and `data_len` describe the decompressed data segment, not
/// including bss. This crate does not read an ExeFS directory or decompress
/// an NSO.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleBytes {
    pub name: ModuleName,
    pub data_off: u64,
    pub data_len: u64,
    pub bss_size: u64,
}

/// NSO image size in bytes, including bss, rounded up to 4 KiB.
pub fn image_size(data_off: u64, data_len: u64, bss_size: u64) -> Option<u64> {
    let end = data_off.checked_add(data_len)?.checked_add(bss_size)?;
    end.checked_add(0xfff).map(|sum| sum & !0xfff)
}

/// Place `modules` in Horizon load order using the layout crate's rules.
pub fn place_modules(modules: &[ModuleBytes]) -> Result<ModuleLayout, PlaceError> {
    let mut present = Vec::with_capacity(modules.len());
    for module in modules {
        let size = image_size(module.data_off, module.data_len, module.bss_size)
            .ok_or(PlaceError::Size(module.name))?;
        present.push(PresentModule {
            name: module.name,
            size,
        });
    }
    layout::place(&present).map_err(PlaceError::Layout)
}
