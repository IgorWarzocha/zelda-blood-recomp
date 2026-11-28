//! Guest module bases: Horizon load order, 2 MiB alignment, and the 2^39 limit.
//!
//! Numbers and order match `recomp/layout.py`. The first present module starts
//! at [`FIRST_BASE`]. Each later base is the 2 MiB alignment of the previous
//! base plus that module's image size. The cursor after the last module must
//! stay at or below [`ADDRESS_LIMIT`]. `rtld` is not a module.

use std::fmt;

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
        Self::ORDER
            .into_iter()
            .find(|module| module.as_str() == name)
    }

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

const _: () = {
    let mut index = 0;
    while index < ModuleName::ORDER.len() {
        assert!(ModuleName::ORDER[index].order_index() == index);
        index += 1;
    }
};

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

/// Round `value` up to a multiple of [`ALIGN`].
///
/// `None` when `value + ALIGN - 1` overflows `u64`.
pub const fn align_up(value: u64) -> Option<u64> {
    match value.checked_add(ALIGN - 1) {
        Some(sum) => Some(sum & !(ALIGN - 1)),
        None => None,
    }
}

const _: () = {
    assert!(ALIGN.is_power_of_two());
    assert!(FIRST_BASE.get() % ALIGN == 0);
    assert!(FIRST_BASE.get() < ADDRESS_LIMIT);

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

/// One module the caller has, with its NSO image size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresentModule {
    pub name: ModuleName,
    pub size: u64,
}

/// One placed module (`name`, `base`, `size`), in [`ModuleName::ORDER`].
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
