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
pub const FIRST_BASE: GuestAddr = GuestAddr::new(0x7000_0000_0000);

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
    /// Placement from image sizes is not implemented.
    NotImplemented,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::NotImplemented => write!(f, "module base placement is not implemented"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// Assign a base to each present module.
///
/// `present` may list modules in any order. Each [`ModuleName`] appears at most
/// once. Omitted modules are skipped. [`ModuleName::ORDER`] decides which
/// present module is placed next. The first starts at [`FIRST_BASE`]. The next
/// base is [`align_up`] of the previous base plus that module's size. Placement
/// fails when the cursor after a module is above [`ADDRESS_LIMIT`].
///
/// Stub: does not read an ExeFS directory or assign bases.
pub fn place(present: &[PresentModule]) -> Result<ModuleLayout, LayoutError> {
    let _ = present;
    Err(LayoutError::NotImplemented)
}

const _: () = {
    assert!(ALIGN.is_power_of_two());
    assert!(FIRST_BASE.get() % ALIGN == 0);
    assert!(FIRST_BASE.get() < ADDRESS_LIMIT);
    assert!(ModuleName::ORDER.len() == 12);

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
