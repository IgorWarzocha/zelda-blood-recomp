//! Loads ExeFS NSO modules at layout bases, relocates the data segment, and
//! seals each image.
//!
//! Bases come from `recomp/layout.py` as [`LayoutEntry`]. Boot runs `DT_INIT`.
//! Guest dispatch owns the lifted function table. The C `RtModule` in
//! `runtime/dispatch.h` shares `name`, `base`, and `size` with [`RtModule`] and
//! adds that table. [`RtModule`] is the loader record from `RtLoaded` in
//! `runtime/host.h`.
//!
//! The returned image is what belongs at `module.base`. Mapping it into the
//! guest window stays with the platform. Bytes below `data_off` stay read-only.
//! Host overrides and jump-slot observers are [`RelocationBindings`]. Every
//! other strong symbol uses the guest definition, own module first and then
//! load order. A strong import with neither fails the load.
//!
//! `nnMain` must be defined. Every non-jump relocation that names it must hold
//! that guest address, and at least one such reference must exist.
//!
//! Adapted from `runtime/loader.c` and `recomp/nso.py`.

#![forbid(unsafe_code)]

mod bindings;
mod bytes;
mod ctor;
mod dynamic;
mod error;
mod hash;
mod identity;
mod layout;
mod lz4;
mod nso;
mod patch;
mod read;
mod record;
mod relocate;
mod resolve;
mod sealed;
mod symbols;
mod table;

pub use bindings::{HostSymbol, RelocationBindings};
pub use error::{LoadError, RelocTable};
pub use patch::ImagePatch;
pub use record::{
    ADDRESS_LIMIT, BASE_ALIGN, FIRST_BASE, GuestAddr, LayoutEntry, ModuleName, RtModule,
};
pub use sealed::LoadedModule;
pub use symbols::SymbolTable;

use std::path::Path;

/// Load, relocate, and seal every module in `layout`, reading each NSO from `exefs_dir`.
///
/// `layout` is a non-empty subsequence of [`ModuleName::LOAD_ORDER`]. Each file
/// is `exefs_dir` joined with [`ModuleName::as_str`]. The exclusive end of a
/// module may sit on [`ADDRESS_LIMIT`]. Each call parses its files again.
#[must_use = "the sealed images are the loaded modules"]
pub fn load(
    exefs_dir: &Path,
    layout: &[LayoutEntry],
    bindings: RelocationBindings<'_>,
) -> Result<Vec<LoadedModule>, LoadError> {
    Ok(load_symbols(exefs_dir, layout, bindings)?.0)
}

/// [`load`], plus the defined-symbol table `ldr_symbol` reads.
///
/// The first definition in load order wins.
#[must_use = "the sealed images and the symbol table are the loaded modules"]
pub fn load_symbols(
    exefs_dir: &Path,
    layout: &[LayoutEntry],
    bindings: RelocationBindings<'_>,
) -> Result<(Vec<LoadedModule>, SymbolTable), LoadError> {
    load_patched_symbols(exefs_dir, layout, bindings, &[])
}

/// Load and relocate, validate every original patch word, then replace the
/// instructions before sealing. Compiled code and guest-readable bytes agree.
pub fn load_patched_symbols(
    exefs_dir: &Path,
    layout: &[LayoutEntry],
    bindings: RelocationBindings<'_>,
    patches: &[ImagePatch],
) -> Result<(Vec<LoadedModule>, SymbolTable), LoadError> {
    layout::validate(layout)?;
    let mut images = Vec::with_capacity(layout.len());
    let mut dynamics = Vec::with_capacity(layout.len());
    for entry in layout {
        let raw = read::exefs(exefs_dir, entry)?;
        let image = nso::decode(&raw, entry.name, entry.size)?;
        dynamics.push(dynamic::parse(&image.bytes, entry.name)?);
        images.push(image);
    }
    let defs = resolve::definitions(layout, &dynamics);
    for index in 0..images.len() {
        let data_off = images[index].data_off;
        relocate::apply(
            &mut images[index].bytes,
            layout[index].name,
            layout[index].base.get(),
            data_off,
            layout[index].size,
            &dynamics[index],
            &defs,
            bindings,
        )?;
    }
    identity::check(layout, &images, &dynamics, &defs)?;
    patch::apply(layout, &mut images, patches)?;
    let symbols = defs.into_table();
    let mut loaded = Vec::with_capacity(images.len());
    for (index, image) in images.into_iter().enumerate() {
        loaded.push(sealed::seal(layout[index], image, &dynamics[index])?);
    }
    Ok((loaded, symbols))
}
