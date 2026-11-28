//! Loads ExeFS NSO modules at layout bases, relocates the data segment, and
//! seals each image.
//!
//! Host overrides and jump-slot observers are [`RelocationBindings`]. Every
//! other strong symbol uses the guest definition, own module first and then
//! load order. `nnMain` must be defined, and every non-jump relocation naming
//! it must hold that guest address.

#![forbid(unsafe_code)]

mod elf;
mod error;
mod nso;

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

pub use error::{LoadError, RelocTable};

use nso::{NsoImage, read_u32};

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

/// Each module base is aligned to 2 MiB.
pub const BASE_ALIGN: u64 = 0x20_0000;

/// A module must end at or below 2^39. IPC buffers cannot encode a higher address.
pub const ADDRESS_LIMIT: u64 = 1 << 39;

pub(crate) const PAGE: u64 = 0x1000;

/// ExeFS module in Horizon load order: `main`, `subsdk0`..=`subsdk9`, `sdk`.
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

    pub const fn ordinal(self) -> u8 {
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

impl fmt::Display for ModuleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One generated layout row (`RtLayoutEntry`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutEntry {
    pub name: ModuleName,
    pub base: GuestAddr,
    pub size: u64,
}

/// One module after load, relocate, and seal.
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

/// One host stand-in for a dynamic symbol name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostSymbol<'a> {
    pub name: &'a str,
    pub address: GuestAddr,
}

/// Overrides apply to every relocation. Observers apply only to jump slots,
/// and they win over an override of the same name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RelocationBindings<'a> {
    pub overrides: &'a [HostSymbol<'a>],
    pub observers: &'a [HostSymbol<'a>],
}

impl RelocationBindings<'static> {
    pub const NONE: Self = Self {
        overrides: &[],
        observers: &[],
    };
}

/// One validated instruction patch applied before sealing.
#[derive(Clone, Copy, Debug)]
pub struct ImagePatch {
    pub address: u64,
    pub original: u32,
    pub replacement: u32,
}

/// Guest addresses of defined symbols. Load order decides the first one.
pub struct SymbolTable {
    first: HashMap<Vec<u8>, u64>,
}

impl SymbolTable {
    pub(crate) fn from_map(first: HashMap<Vec<u8>, u64>) -> Self {
        Self { first }
    }

    pub fn defined<I, N>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (N, u64)>,
        N: AsRef<[u8]>,
    {
        let mut first = HashMap::new();
        for (name, address) in pairs {
            first.entry(name.as_ref().to_vec()).or_insert(address);
        }
        Self { first }
    }

    pub fn get(&self, name: &str) -> Option<GuestAddr> {
        self.first.get(name.as_bytes()).copied().map(GuestAddr::new)
    }
}

/// Image owned by the loader after relocation.
pub struct LoadedModule {
    pub module: RtModule,
    image: Vec<u8>,
}

impl LoadedModule {
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    pub fn data(&self) -> &[u8] {
        &self.image[self.data_off()..]
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        let off = self.data_off();
        &mut self.image[off..]
    }

    pub fn into_image(self) -> (RtModule, Vec<u8>) {
        (self.module, self.image)
    }

    fn data_off(&self) -> usize {
        let off = self.module.data_off as usize;
        assert!(
            off <= self.image.len(),
            "data offset stays inside the image"
        );
        off
    }
}

impl fmt::Debug for LoadedModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedModule")
            .field("module", &self.module)
            .field("image_len", &self.image.len())
            .finish()
    }
}

/// Load, relocate, and seal every module in `layout`, reading each NSO from `exefs_dir`.
#[must_use = "the sealed images are the loaded modules"]
pub fn load(
    exefs_dir: &Path,
    layout: &[LayoutEntry],
    bindings: RelocationBindings<'_>,
) -> Result<Vec<LoadedModule>, LoadError> {
    Ok(load_symbols(exefs_dir, layout, bindings)?.0)
}

/// [`load`], plus the defined-symbol table `ldr_symbol` reads.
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
    validate_layout(layout)?;
    let mut images = Vec::with_capacity(layout.len());
    let mut dynamics = Vec::with_capacity(layout.len());
    for entry in layout {
        let raw = nso::exefs(exefs_dir, entry)?;
        let image = nso::decode(&raw, entry.name, entry.size)?;
        dynamics.push(elf::parse(&image.bytes, entry.name)?);
        images.push(image);
    }
    let defs = elf::definitions(layout, &dynamics);
    for index in 0..images.len() {
        let data_off = images[index].data_off;
        elf::relocate(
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
    elf::check_identity(layout, &images, &dynamics, &defs)?;
    apply_patches(layout, &mut images, patches)?;
    let symbols = defs.into_table();
    let mut loaded = Vec::with_capacity(images.len());
    for (index, image) in images.into_iter().enumerate() {
        loaded.push(seal(layout[index], image, &dynamics[index])?);
    }
    Ok((loaded, symbols))
}

fn validate_layout(layout: &[LayoutEntry]) -> Result<(), LoadError> {
    if layout.is_empty() {
        return Err(LoadError::EmptyLayout);
    }
    let mut previous: Option<u8> = None;
    let mut ranges = Vec::with_capacity(layout.len());
    for (index, entry) in layout.iter().enumerate() {
        if layout[..index]
            .iter()
            .any(|earlier| earlier.name == entry.name)
        {
            return Err(LoadError::Duplicate { name: entry.name });
        }
        let ordinal = entry.name.ordinal();
        if previous.is_some_and(|prev| ordinal < prev) {
            return Err(LoadError::OutOfOrder { name: entry.name });
        }
        previous = Some(ordinal);
        if entry.base.get() % BASE_ALIGN != 0 {
            return Err(LoadError::UnalignedBase { name: entry.name });
        }
        if entry.size == 0 {
            return Err(LoadError::ZeroSize { name: entry.name });
        }
        let Some(end) = entry.base.get().checked_add(entry.size) else {
            return Err(LoadError::AddressLimit { name: entry.name });
        };
        if end > ADDRESS_LIMIT {
            return Err(LoadError::AddressLimit { name: entry.name });
        }
        ranges.push((entry.base.get(), end, entry.name));
    }
    for left in 0..ranges.len() {
        for right in (left + 1)..ranges.len() {
            let overlap = ranges[left].0 < ranges[right].1 && ranges[right].0 < ranges[left].1;
            if overlap {
                return Err(LoadError::Overlap {
                    name: ranges[right].2,
                });
            }
        }
    }
    Ok(())
}

fn apply_patches(
    layout: &[LayoutEntry],
    images: &mut [NsoImage],
    patches: &[ImagePatch],
) -> Result<(), LoadError> {
    let mut writes: Vec<(usize, u64, u32)> = Vec::with_capacity(patches.len());
    for patch in patches {
        let fail = |actual| LoadError::ImagePatch {
            address: patch.address,
            expected: patch.original,
            actual,
        };
        if patch.address & 3 != 0
            || writes
                .iter()
                .any(|&(index, offset, _)| layout[index].base.get() + offset == patch.address)
        {
            return Err(fail(None));
        }
        let (index, offset) = layout
            .iter()
            .enumerate()
            .find_map(|(index, entry)| {
                let offset = patch.address.checked_sub(entry.base.get())?;
                (offset.checked_add(4)? <= entry.size).then_some((index, offset))
            })
            .ok_or_else(|| fail(None))?;
        let actual = read_u32(&images[index].bytes, offset);
        if actual != Some(patch.original) {
            return Err(fail(actual));
        }
        writes.push((index, offset, patch.replacement));
    }
    for (index, offset, value) in writes {
        images[index].bytes[offset as usize..offset as usize + 4]
            .copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

fn seal(
    entry: LayoutEntry,
    image: NsoImage,
    dynamic: &elf::Dynamic,
) -> Result<LoadedModule, LoadError> {
    let base = entry.base.get();
    let ctor_flag = ctor_flag(
        &image.bytes,
        base,
        dynamic.init,
        image.data_off,
        entry.size,
        entry.name,
    )?;
    let module = RtModule {
        name: entry.name,
        base: entry.base,
        size: entry.size,
        text_end: image.text_end,
        data_off: image.data_off,
        init: dynamic
            .init
            .map(|off| GuestAddr::new(base.wrapping_add(off))),
        init_array: dynamic
            .init_array
            .map(|off| GuestAddr::new(base.wrapping_add(off))),
        init_array_size: dynamic.init_array_size,
        ctor_flag: ctor_flag.map(GuestAddr::new),
    };
    Ok(LoadedModule {
        module,
        image: image.bytes,
    })
}

fn ctor_flag(
    image: &[u8],
    base: u64,
    init: Option<u64>,
    data_off: u64,
    size: u64,
    name: ModuleName,
) -> Result<Option<u64>, LoadError> {
    const PACIBSP: u32 = 0xd503_237f;
    let Some(init_off) = init else {
        return Ok(None);
    };
    let first = read_u32(image, init_off).ok_or(LoadError::Dynamic { name })?;
    let adrp_at = if first == PACIBSP { 20 } else { 16 };
    let Some(adrp) = read_u32(image, init_off + adrp_at) else {
        return Ok(None);
    };
    if adrp & 0x9f00_0000 != 0x9000_0000 {
        return Ok(None);
    }
    let reg = adrp & 31;
    for step in [4u64, 8] {
        let Some(word) = read_u32(image, init_off + adrp_at + step) else {
            continue;
        };
        if word & 0xffc0_0000 != 0xb940_0000 || ((word >> 5) & 31) != reg {
            continue;
        }
        let raw = i64::from(((adrp >> 29) & 3) | (((adrp >> 5) & 0x7_ffff) << 2));
        let imm = (raw ^ (1 << 20)) - (1 << 20);
        let pc = base.wrapping_add(init_off).wrapping_add(adrp_at);
        let flag = (pc & !0xfff)
            .wrapping_add((imm as u64).wrapping_mul(PAGE))
            .wrapping_add(u64::from((word >> 10) & 0xfff) * 4);
        let data = base.wrapping_add(data_off);
        if flag >= data && flag < base.wrapping_add(size) {
            return Ok(Some(flag));
        }
        return Ok(None);
    }
    Ok(None)
}
