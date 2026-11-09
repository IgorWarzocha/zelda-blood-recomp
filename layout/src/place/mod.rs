//! Assign a base to each module the caller has.

use std::fmt;

use crate::addr::{ADDRESS_LIMIT, FIRST_BASE, GuestAddr, align_up};
use crate::name::ModuleName;

/// One module the caller has, with its NSO image size.
///
/// `size` includes bss and is already rounded to 4 KiB. This crate does not parse NSO bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentModule {
    pub name: ModuleName,
    pub size: u64,
}

/// One placed module (`name`, `base`, `size`), in [`ModuleName::ORDER`].
///
/// `base` is 2 MiB aligned. The generator writes the same triple to `layout.h`
/// as `MOD_<NAME>_BASE` and `MOD_<NAME>_SIZE`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutEntry {
    pub name: ModuleName,
    pub base: GuestAddr,
    pub size: u64,
}

/// Bases for the modules that are present, in load order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleLayout {
    pub modules: Vec<LayoutEntry>,
}

/// Why [`place`] did not return bases.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    /// `present` lists the same module more than once.
    Duplicate(ModuleName),
    /// `base + size`, or aligning that sum to [`crate::ALIGN`], overflowed `u64`.
    Overflow,
    /// The aligned cursor after a module is above [`ADDRESS_LIMIT`].
    ///
    /// `cursor` is that address, which is what `recomp/layout.py` reports.
    AboveAddressLimit { cursor: GuestAddr },
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::Duplicate(name) => {
                write!(f, "module {} is listed more than once", name.as_str())
            }
            LayoutError::Overflow => write!(f, "module placement overflowed u64"),
            LayoutError::AboveAddressLimit { cursor } => {
                write!(f, "modules end at {:#x}, above 2^39", cursor.get())
            }
        }
    }
}

impl std::error::Error for LayoutError {}

/// Assign a base to each present module.
///
/// `present` may list modules in any order. Omitted modules are skipped.
/// [`ModuleName::ORDER`] decides which present module is placed next. The first
/// starts at [`FIRST_BASE`]. The next base is [`align_up`] of the previous base
/// plus that module's size. A repeated [`ModuleName`] fails. Placement also
/// fails when `base + size` or that alignment overflows `u64`, or when the
/// cursor after a module is above [`ADDRESS_LIMIT`].
///
/// Sizes are the caller's NSO image sizes. This does not read an ExeFS directory.
pub fn place(present: &[PresentModule]) -> Result<ModuleLayout, LayoutError> {
    let mut sizes = [None; ModuleName::ORDER.len()];
    for module in present {
        let index = module.name.order_index();
        if sizes[index].is_some() {
            return Err(LayoutError::Duplicate(module.name));
        }
        sizes[index] = Some(module.size);
    }

    let mut modules = Vec::with_capacity(present.len());
    let mut cursor = FIRST_BASE.get();
    for name in ModuleName::ORDER {
        let Some(size) = sizes[name.order_index()] else {
            continue;
        };
        let base = cursor;
        let end = base.checked_add(size).ok_or(LayoutError::Overflow)?;
        cursor = align_up(end).ok_or(LayoutError::Overflow)?;
        if cursor > ADDRESS_LIMIT {
            return Err(LayoutError::AboveAddressLimit {
                cursor: GuestAddr::new(cursor),
            });
        }
        modules.push(LayoutEntry {
            name,
            base: GuestAddr::new(base),
            size,
        });
    }
    Ok(ModuleLayout { modules })
}

#[cfg(test)]
mod tests;
