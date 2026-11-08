//! Guest module bases.
//!
//! Numbers and order match `recomp/layout.py`. The first present module starts
//! at [`FIRST_BASE`]. Each later base is the 2 MiB alignment of the previous
//! base plus that module's image size. The cursor after the last module must
//! stay at or below [`ADDRESS_LIMIT`]. `rtld` is not a module.
//!
//! `size` is the caller's NSO image size in bytes, including bss. `layout.h`
//! and `layout.json` remain outputs of the generator.

use std::fmt;

/// Guest address. In the current runtime it equals the host address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// First module base (`recomp/layout.py` `FIRST_BASE`).
pub const FIRST_BASE: GuestAddr = GuestAddr::new(0x70_0000_0000);

/// Module bases are aligned to 2 MiB (`recomp/layout.py` `ALIGN`).
pub const ALIGN: u64 = 0x20_0000;

/// IPC buffers encode 39 address bits (`recomp/layout.py` `ADDRESS_LIMIT`).
///
/// The cursor after the last placed module may equal this value and must not pass it.
pub const ADDRESS_LIMIT: u64 = 1 << 39;

/// ExeFS module in Horizon load order: `main`, `subsdk0`..=`subsdk9`, `sdk`.
///
/// rtld is dropped. The host links these modules. A game's layout is the subset
/// whose ExeFS file is present.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ModuleName {
    Main,
    Subsdk0,
    Subsdk1,
    Subsdk2,
    Subsdk3,
    Subsdk4,
    Subsdk5,
    Subsdk6,
    Subsdk7,
    Subsdk8,
    Subsdk9,
    Sdk,
}

impl ModuleName {
    pub const ORDER: [Self; 12] = [
        Self::Main,
        Self::Subsdk0,
        Self::Subsdk1,
        Self::Subsdk2,
        Self::Subsdk3,
        Self::Subsdk4,
        Self::Subsdk5,
        Self::Subsdk6,
        Self::Subsdk7,
        Self::Subsdk8,
        Self::Subsdk9,
        Self::Sdk,
    ];

    /// ExeFS file name (`main`, `subsdk0`, `sdk`). Not `main.npdm`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subsdk0 => "subsdk0",
            Self::Subsdk1 => "subsdk1",
            Self::Subsdk2 => "subsdk2",
            Self::Subsdk3 => "subsdk3",
            Self::Subsdk4 => "subsdk4",
            Self::Subsdk5 => "subsdk5",
            Self::Subsdk6 => "subsdk6",
            Self::Subsdk7 => "subsdk7",
            Self::Subsdk8 => "subsdk8",
            Self::Subsdk9 => "subsdk9",
            Self::Sdk => "sdk",
        }
    }

    pub fn from_exefs_name(name: &str) -> Option<Self> {
        Self::ORDER.into_iter().find(|module| module.as_str() == name)
    }

    /// Position in [`Self::ORDER`]. A match, because derived [`PartialEq`] is not const
    /// on this crate's rust-version.
    const fn order_index(self) -> usize {
        match self {
            Self::Main => 0,
            Self::Subsdk0 => 1,
            Self::Subsdk1 => 2,
            Self::Subsdk2 => 3,
            Self::Subsdk3 => 4,
            Self::Subsdk4 => 5,
            Self::Subsdk5 => 6,
            Self::Subsdk6 => 7,
            Self::Subsdk7 => 8,
            Self::Subsdk8 => 9,
            Self::Subsdk9 => 10,
            Self::Sdk => 11,
        }
    }
}

/// Round `value` up to a multiple of [`ALIGN`].
///
/// `None` when `value + ALIGN - 1` overflows `u64`.
pub const fn align_up(value: u64) -> Option<u64> {
    match value.checked_add(ALIGN - 1) {
        Some(sum) => Some(sum & !(ALIGN - 1)),
        None => None,
    }
}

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
    /// `base + size`, or aligning that sum to [`ALIGN`], overflowed `u64`.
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

const _: () = {
    assert!(ALIGN == 0x20_0000);
    assert!(ALIGN.is_power_of_two());
    assert!(FIRST_BASE.get() == 0x70_0000_0000);
    assert!(FIRST_BASE.get() % ALIGN == 0);
    assert!(FIRST_BASE.get() < ADDRESS_LIMIT);
    assert!(ModuleName::ORDER.len() == 12);
    let mut index = 0;
    while index < ModuleName::ORDER.len() {
        assert!(ModuleName::ORDER[index].order_index() == index);
        index += 1;
    }

    match align_up(0) {
        Some(v) => assert!(v == 0),
        None => panic!("align"),
    }
    match align_up(1) {
        Some(v) => assert!(v == ALIGN),
        None => panic!("align"),
    }
    match align_up(ALIGN) {
        Some(v) => assert!(v == ALIGN),
        None => panic!("align"),
    }
    match align_up(ALIGN + 1) {
        Some(v) => assert!(v == ALIGN * 2),
        None => panic!("align"),
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    fn module(name: ModuleName, size: u64) -> PresentModule {
        PresentModule { name, size }
    }

    fn entry(name: ModuleName, base: u64, size: u64) -> LayoutEntry {
        LayoutEntry {
            name,
            base: GuestAddr::new(base),
            size,
        }
    }

    #[test]
    fn places_present_modules_in_load_order() {
        // Listed sdk-first. subsdk1..=subsdk9 are absent and must not consume a slot,
        // so sdk follows subsdk0 by one alignment, not by nine.
        let layout = place(&[
            module(ModuleName::Sdk, ALIGN + 1),
            module(ModuleName::Main, ALIGN),
            module(ModuleName::Subsdk0, 1),
        ])
        .unwrap();
        assert_eq!(
            layout.modules,
            vec![
                entry(ModuleName::Main, 0x70_0000_0000, ALIGN),
                entry(ModuleName::Subsdk0, 0x70_0020_0000, 1),
                entry(ModuleName::Sdk, 0x70_0040_0000, ALIGN + 1),
            ]
        );
    }

    #[test]
    fn an_absent_main_stays_on_first_base() {
        let layout = place(&[module(ModuleName::Sdk, 0x1000)]).unwrap();
        assert_eq!(
            layout.modules,
            vec![entry(ModuleName::Sdk, 0x70_0000_0000, 0x1000)]
        );
    }

    #[test]
    fn every_module_advances_one_alignment() {
        let present: Vec<_> = ModuleName::ORDER
            .into_iter()
            .map(|name| module(name, 1))
            .collect();
        let layout = place(&present).unwrap();
        assert_eq!(layout.modules.len(), ModuleName::ORDER.len());
        for (index, module) in layout.modules.iter().enumerate() {
            assert_eq!(module.name, ModuleName::ORDER[index]);
            assert_eq!(module.size, 1);
            assert_eq!(module.base.get(), 0x70_0000_0000 + (index as u64) * ALIGN);
        }
    }

    #[test]
    fn a_zero_size_does_not_advance_the_cursor() {
        // layout.py sets the next base to align_up(base + size). Zero stays put.
        let layout =
            place(&[module(ModuleName::Main, 0), module(ModuleName::Sdk, 0x1000)]).unwrap();
        assert_eq!(
            layout.modules,
            vec![
                entry(ModuleName::Main, 0x70_0000_0000, 0),
                entry(ModuleName::Sdk, 0x70_0000_0000, 0x1000),
            ]
        );
    }

    #[test]
    fn no_modules_place_nothing() {
        let present: &[PresentModule] = &[];
        assert!(place(present).unwrap().modules.is_empty());
    }

    #[test]
    fn cursor_may_land_on_the_address_limit() {
        let size = (1 << 39) - 0x70_0000_0000;
        let layout = place(&[module(ModuleName::Main, size)]).unwrap();
        assert_eq!(
            layout.modules,
            vec![entry(ModuleName::Main, 0x70_0000_0000, size)]
        );
    }

    #[test]
    fn cursor_past_the_address_limit_fails() {
        assert_eq!(
            place(&[module(ModuleName::Main, (1 << 39) - 0x70_0000_0000 + 1)]),
            Err(LayoutError::AboveAddressLimit {
                cursor: GuestAddr::new(0x80_0020_0000),
            })
        );
    }

    #[test]
    fn a_later_module_can_pass_the_address_limit() {
        assert_eq!(
            place(&[
                module(ModuleName::Main, (1 << 39) - 0x70_0000_0000),
                module(ModuleName::Sdk, 1),
            ]),
            Err(LayoutError::AboveAddressLimit {
                cursor: GuestAddr::new(0x80_0020_0000),
            })
        );
    }

    #[test]
    fn a_repeated_module_fails() {
        assert_eq!(
            place(&[
                module(ModuleName::Main, 1),
                module(ModuleName::Sdk, 1),
                module(ModuleName::Main, ALIGN),
            ]),
            Err(LayoutError::Duplicate(ModuleName::Main))
        );
    }

    #[test]
    fn a_size_that_overflows_u64_fails() {
        assert_eq!(
            place(&[module(ModuleName::Main, u64::MAX)]),
            Err(LayoutError::Overflow)
        );
    }

    #[test]
    fn alignment_that_overflows_u64_fails() {
        assert_eq!(
            place(&[module(ModuleName::Sdk, u64::MAX - 0x70_0000_0000)]),
            Err(LayoutError::Overflow)
        );
    }
}
