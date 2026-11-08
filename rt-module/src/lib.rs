//! Owns NSO placement at layout bases, relocation into the data segment, and
//! the sealed [`RtModule`] record.
//!
//! Bases are chosen by `recomp/layout.py` and passed in as [`LayoutEntry`].
//! Boot runs `DT_INIT`. Guest dispatch owns the lifted function table: the C
//! `RtModule` in `runtime/dispatch.h` shares `name`, `base`, and `size` with
//! this record and adds that table. The fields below are the loader's
//! published record (`RtLoaded` in `runtime/host.h`).

use std::fmt;
use std::path::Path;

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

/// Each module base is aligned to 2 MiB.
pub const BASE_ALIGN: u64 = 0x20_0000;

/// A module must end below 2^39. IPC buffers cannot encode a higher address.
pub const ADDRESS_LIMIT: u64 = 1 << 39;

/// ExeFS module in Horizon load order: `main`, `subsdk0`..=`subsdk9`, `sdk`.
///
/// rtld is not a module. A game's layout is the subset present in its ExeFS.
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
    pub const LOAD_ORDER: [Self; 12] = [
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

    /// ExeFS file name (`main`, `subsdk0`, `sdk`). Not `main.npdm`.
    pub fn from_exefs_name(name: &str) -> Option<Self> {
        Self::LOAD_ORDER
            .into_iter()
            .find(|module| module.as_str() == name)
    }
}

/// One generated layout row (`RtLayoutEntry`).
///
/// `base` is 2 MiB aligned. `base + size` stays below [`ADDRESS_LIMIT`].
/// This crate places an NSO at `base`; it does not choose the base.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutEntry {
    pub name: ModuleName,
    pub base: GuestAddr,
    pub size: u64,
}

/// One module after load, relocate, and seal.
///
/// `text_end` and `data_off` are byte offsets from `base`. `init`,
/// `init_array`, and `ctor_flag` are absolute guest addresses. Relocations
/// write only at or above `data_off`, and only inside the image. `data_off`
/// is page aligned. `.text` then `.rodata` then data, including bss in `size`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RtModule {
    pub name: ModuleName,
    pub base: GuestAddr,
    /// Bytes committed at `base`, 4 KiB aligned, including bss.
    pub size: u64,
    /// First byte past `.text`.
    pub text_end: u64,
    /// Data segment. Page aligned.
    pub data_off: u64,
    /// `DT_INIT`. `None` when the module has none.
    pub init: Option<GuestAddr>,
    /// `DT_INIT_ARRAY`.
    pub init_array: Option<GuestAddr>,
    /// `DT_INIT_ARRAYSZ`, in bytes.
    pub init_array_size: u64,
    /// Constructor flag that `DT_INIT` updates. `None` when it cannot be decoded.
    pub ctor_flag: Option<GuestAddr>,
}

/// Why [`load`] did not return modules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    /// Loading is not implemented.
    NotImplemented,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::NotImplemented => write!(f, "runtime module loading is not implemented"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Load, relocate, and seal every module in `layout`, reading each NSO from `exefs_dir`.
///
/// `layout` is in [`ModuleName::LOAD_ORDER`]. Generated code embeds absolute
/// guest addresses, so each image must sit at its layout base and relocations
/// may write only the data segment. Call once, after guest memory is reserved.
/// The caller owns the returned modules, in layout order.
///
/// Stub: does not read `exefs_dir`, commit memory, or relocate.
pub fn load(exefs_dir: &Path, layout: &[LayoutEntry]) -> Result<Vec<RtModule>, LoadError> {
    let _ = (exefs_dir, layout);
    Err(LoadError::NotImplemented)
}
