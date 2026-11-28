//! MOD0 dynamic parsing, symbol resolution, RELA/RELR relocation, and `nnMain` identity check.

use std::collections::HashMap;

use crate::nso::{NsoImage, cstr, read_i32, read_i64, read_u32, read_u64, write_u64};
use crate::{HostSymbol, LayoutEntry, LoadError, ModuleName, RelocTable, RelocationBindings};

const R_AARCH64_ABS64: u32 = 257;
const R_AARCH64_GLOB_DAT: u32 = 1025;
const R_AARCH64_JUMP_SLOT: u32 = 1026;
const R_AARCH64_RELATIVE: u32 = 1027;

const DT_NULL: u64 = 0;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_INIT: u64 = 12;
const DT_JMPREL: u64 = 23;
const DT_INIT_ARRAY: u64 = 25;
const DT_INIT_ARRAYSZ: u64 = 27;
const DT_RELRSZ: u64 = 0x23;
const DT_RELR: u64 = 0x24;
const DT_GNU_HASH: u64 = 0x6fff_fef5;

pub(crate) struct Symbol {
    pub name: Vec<u8>,
    pub info: u8,
    pub shndx: u16,
    pub value: u64,
}

impl Symbol {
    fn defined(&self) -> bool {
        self.shndx != 0
    }

    fn weak(&self) -> bool {
        self.info >> 4 == 2
    }
}

pub(crate) struct Rela {
    pub offset: u64,
    pub reloc_type: u32,
    pub symbol: u32,
    pub addend: i64,
}

pub(crate) struct Dynamic {
    pub symbols: Vec<Symbol>,
    pub rela: Vec<Rela>,
    pub jmprel: Vec<Rela>,
    pub relr: Vec<u64>,
    pub init: Option<u64>,
    pub init_array: Option<u64>,
    pub init_array_size: u64,
}

struct Tags {
    symtab: Option<u64>,
    strtab: Option<u64>,
    hash: Option<u64>,
    gnu_hash: Option<u64>,
    rela: Option<u64>,
    relasz: Option<u64>,
    jmprel: Option<u64>,
    pltrelsz: Option<u64>,
    relr: Option<u64>,
    relrsz: Option<u64>,
    init: Option<u64>,
    init_array: Option<u64>,
    init_array_size: Option<u64>,
}

pub(crate) fn parse(image: &[u8], name: ModuleName) -> Result<Dynamic, LoadError> {
    let tags = tags(image, name)?;
    let nsyms = symbol_count(image, tags.hash, tags.gnu_hash, name)?;
    if nsyms > image.len() as u64 / 24 {
        return Err(LoadError::Dynamic { name });
    }
    let symtab = tags.symtab.ok_or(LoadError::Dynamic { name })?;
    let strtab = tags.strtab.ok_or(LoadError::Dynamic { name })?;
    let symbols = symbols(image, name, symtab, strtab, nsyms)?;
    let rela = relas(image, name, tags.rela, tags.relasz.unwrap_or(0))?;
    let jmprel = relas(image, name, tags.jmprel, tags.pltrelsz.unwrap_or(0))?;
    let relr = words(image, name, tags.relr, tags.relrsz.unwrap_or(0))?;
    if let Some(off) = tags.init {
        if off
            .checked_add(4)
            .map(|end| end > image.len() as u64)
            .unwrap_or(true)
        {
            return Err(LoadError::Dynamic { name });
        }
    }
    if let Some(off) = tags.init_array {
        let size = tags.init_array_size.unwrap_or(0);
        if off
            .checked_add(size)
            .map(|end| end > image.len() as u64)
            .unwrap_or(true)
        {
            return Err(LoadError::Dynamic { name });
        }
    }
    Ok(Dynamic {
        symbols,
        rela,
        jmprel,
        relr,
        init: tags.init,
        init_array: tags.init_array,
        init_array_size: tags.init_array_size.unwrap_or(0),
    })
}

fn tags(image: &[u8], name: ModuleName) -> Result<Tags, LoadError> {
    let mod0 = u64::from(read_u32(image, 4).ok_or(LoadError::MissingMod0 { name })?);
    let magic = usize::try_from(mod0)
        .ok()
        .and_then(|off| image.get(off..off.checked_add(4)?));
    if magic != Some(b"MOD0".as_slice()) {
        return Err(LoadError::MissingMod0 { name });
    }
    let relative = i64::from(read_i32(image, mod0 + 4).ok_or(LoadError::MissingMod0 { name })?);
    let dyn_off = i64::try_from(mod0)
        .ok()
        .and_then(|base| base.checked_add(relative))
        .filter(|off| *off >= 0)
        .ok_or(LoadError::MissingMod0 { name })? as u64;
    let mut tags = Tags {
        symtab: None,
        strtab: None,
        hash: None,
        gnu_hash: None,
        rela: None,
        relasz: None,
        jmprel: None,
        pltrelsz: None,
        relr: None,
        relrsz: None,
        init: None,
        init_array: None,
        init_array_size: None,
    };
    let mut off = dyn_off;
    let mut steps = 0u64;
    loop {
        if steps > image.len() as u64 / 16 {
            return Err(LoadError::Dynamic { name });
        }
        steps += 1;
        let tag = read_u64(image, off).ok_or(LoadError::Dynamic { name })?;
        let value = read_u64(image, off + 8).ok_or(LoadError::Dynamic { name })?;
        off = off.checked_add(16).ok_or(LoadError::Dynamic { name })?;
        if tag == DT_NULL {
            break;
        }
        let slot = match tag {
            DT_SYMTAB => &mut tags.symtab,
            DT_STRTAB => &mut tags.strtab,
            DT_HASH => &mut tags.hash,
            DT_GNU_HASH => &mut tags.gnu_hash,
            DT_RELA => &mut tags.rela,
            DT_RELASZ => &mut tags.relasz,
            DT_JMPREL => &mut tags.jmprel,
            DT_PLTRELSZ => &mut tags.pltrelsz,
            DT_RELR => &mut tags.relr,
            DT_RELRSZ => &mut tags.relrsz,
            DT_INIT => &mut tags.init,
            DT_INIT_ARRAY => &mut tags.init_array,
            DT_INIT_ARRAYSZ => &mut tags.init_array_size,
            _ => continue,
        };
        *slot = Some(value);
    }
    Ok(tags)
}

fn symbol_count(
    image: &[u8],
    hash: Option<u64>,
    gnu: Option<u64>,
    name: ModuleName,
) -> Result<u64, LoadError> {
    if let Some(hash) = hash {
        let nchain = read_u32(
            image,
            hash.checked_add(4).ok_or(LoadError::Dynamic { name })?,
        )
        .ok_or(LoadError::Dynamic { name })?;
        return Ok(u64::from(nchain));
    }
    gnu_count(image, gnu.ok_or(LoadError::Dynamic { name })?, name)
}

fn gnu_count(image: &[u8], gnu: u64, name: ModuleName) -> Result<u64, LoadError> {
    let nbuckets = u64::from(word(image, gnu, name)?);
    let symoffset = u64::from(word(image, gnu + 4, name)?);
    let bloom = u64::from(word(image, gnu + 8, name)?);
    let bloom_bytes = bloom.checked_mul(8).ok_or(LoadError::Dynamic { name })?;
    let buckets = gnu
        .checked_add(16)
        .and_then(|off| off.checked_add(bloom_bytes))
        .ok_or(LoadError::Dynamic { name })?;
    let bucket_bytes = nbuckets.checked_mul(4).ok_or(LoadError::Dynamic { name })?;
    let chains = buckets
        .checked_add(bucket_bytes)
        .ok_or(LoadError::Dynamic { name })?;
    if chains > image.len() as u64 {
        return Err(LoadError::Dynamic { name });
    }
    let mut last = 0u64;
    for index in 0..nbuckets {
        let value = u64::from(word(image, buckets + index * 4, name)?);
        if value > last {
            last = value;
        }
    }
    if last < symoffset {
        return Ok(symoffset);
    }
    let mut steps = 0u64;
    let step_limit = image.len() as u64 / 4 + 1;
    loop {
        let index = last
            .checked_sub(symoffset)
            .ok_or(LoadError::Dynamic { name })?;
        let off = chains
            .checked_add(index.checked_mul(4).ok_or(LoadError::Dynamic { name })?)
            .ok_or(LoadError::Dynamic { name })?;
        let chain = word(image, off, name)?;
        if chain & 1 == 1 {
            return Ok(last + 1);
        }
        last += 1;
        steps += 1;
        if steps > step_limit {
            return Err(LoadError::Dynamic { name });
        }
    }
}

fn word(image: &[u8], off: u64, name: ModuleName) -> Result<u32, LoadError> {
    read_u32(image, off).ok_or(LoadError::Dynamic { name })
}

fn symbols(
    image: &[u8],
    name: ModuleName,
    symtab: u64,
    strtab: u64,
    nsyms: u64,
) -> Result<Vec<Symbol>, LoadError> {
    let mut symbols = Vec::with_capacity(nsyms as usize);
    for index in 0..nsyms {
        let off = symtab
            .checked_add(index.checked_mul(24).ok_or(LoadError::Dynamic { name })?)
            .ok_or(LoadError::Dynamic { name })?;
        if off
            .checked_add(24)
            .map(|end| end > image.len() as u64)
            .unwrap_or(true)
        {
            return Err(LoadError::Dynamic { name });
        }
        let header = read_u32(image, off + 4).ok_or(LoadError::Dynamic { name })?;
        let name_off = u64::from(read_u32(image, off).ok_or(LoadError::Dynamic { name })?);
        let at = strtab.checked_add(name_off).ok_or(LoadError::SymbolName {
            name,
            index: index as u32,
        })?;
        symbols.push(Symbol {
            name: cstr(image, at).ok_or(LoadError::SymbolName {
                name,
                index: index as u32,
            })?,
            info: header as u8,
            shndx: (header >> 16) as u16,
            value: read_u64(image, off + 8).ok_or(LoadError::Dynamic { name })?,
        });
    }
    Ok(symbols)
}

fn relas(
    image: &[u8],
    name: ModuleName,
    base: Option<u64>,
    nbytes: u64,
) -> Result<Vec<Rela>, LoadError> {
    let Some(base) = base else {
        return Ok(Vec::new());
    };
    let count = nbytes / 24;
    if count > 0
        && base
            .checked_add(count.saturating_mul(24))
            .map(|end| end > image.len() as u64)
            .unwrap_or(true)
    {
        return Err(LoadError::Dynamic { name });
    }
    let count = usize::try_from(count).map_err(|_| LoadError::Dynamic { name })?;
    let mut out = Vec::with_capacity(count);
    for index in 0..count as u64 {
        let off = base + index * 24;
        let info = read_u64(image, off + 8).ok_or(LoadError::Dynamic { name })?;
        out.push(Rela {
            offset: read_u64(image, off).ok_or(LoadError::Dynamic { name })?,
            reloc_type: info as u32,
            symbol: (info >> 32) as u32,
            addend: read_i64(image, off + 16).ok_or(LoadError::Dynamic { name })?,
        });
    }
    Ok(out)
}

fn words(
    image: &[u8],
    name: ModuleName,
    base: Option<u64>,
    nbytes: u64,
) -> Result<Vec<u64>, LoadError> {
    let Some(base) = base else {
        return Ok(Vec::new());
    };
    let count = nbytes / 8;
    if count > 0
        && base
            .checked_add(count.saturating_mul(8))
            .map(|end| end > image.len() as u64)
            .unwrap_or(true)
    {
        return Err(LoadError::Dynamic { name });
    }
    let count = usize::try_from(count).map_err(|_| LoadError::Dynamic { name })?;
    let mut out = Vec::with_capacity(count);
    for index in 0..count as u64 {
        out.push(read_u64(image, base + index * 8).ok_or(LoadError::Dynamic { name })?);
    }
    Ok(out)
}

pub(crate) struct Definitions {
    first: HashMap<Vec<u8>, u64>,
}

impl Definitions {
    pub(crate) fn get(&self, name: &[u8]) -> Option<u64> {
        self.first.get(name).copied()
    }

    pub(crate) fn into_table(self) -> crate::SymbolTable {
        crate::SymbolTable::from_map(self.first)
    }
}

pub(crate) fn definitions(layout: &[LayoutEntry], dynamics: &[Dynamic]) -> Definitions {
    let mut first = HashMap::new();
    for (entry, dynamic) in layout.iter().zip(dynamics) {
        for symbol in &dynamic.symbols {
            if !symbol.defined() || symbol.name.is_empty() {
                continue;
            }
            let address = entry.base.get().wrapping_add(symbol.value);
            first.entry(symbol.name.clone()).or_insert(address);
        }
    }
    Definitions { first }
}

enum Target {
    Address(u64),
    Weak,
}

fn bind(
    name: ModuleName,
    symbols: &[Symbol],
    index: u32,
    base: u64,
    defs: &Definitions,
    bindings: RelocationBindings<'_>,
    jump: bool,
) -> Result<Target, LoadError> {
    let symbol = &symbols[index as usize];
    if jump {
        if let Some(address) = find_host(bindings.observers, &symbol.name) {
            return Ok(Target::Address(address));
        }
    }
    if let Some(address) = find_host(bindings.overrides, &symbol.name) {
        return Ok(Target::Address(address));
    }
    if symbol.defined() {
        return Ok(Target::Address(base.wrapping_add(symbol.value)));
    }
    if let Some(address) = defs.get(&symbol.name) {
        return Ok(Target::Address(address));
    }
    if symbol.weak() {
        return Ok(Target::Weak);
    }
    Err(LoadError::Unresolved {
        name,
        symbol: String::from_utf8_lossy(&symbol.name).into_owned(),
    })
}

fn find_host(symbols: &[HostSymbol<'_>], name: &[u8]) -> Option<u64> {
    symbols
        .iter()
        .find(|symbol| symbol.name.as_bytes() == name)
        .map(|symbol| symbol.address.get())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn relocate(
    image: &mut [u8],
    name: ModuleName,
    base: u64,
    data_off: u64,
    size: u64,
    dynamic: &Dynamic,
    defs: &Definitions,
    bindings: RelocationBindings<'_>,
) -> Result<(), LoadError> {
    apply_table(
        image,
        name,
        base,
        data_off,
        size,
        dynamic,
        defs,
        bindings,
        &dynamic.rela,
        RelocTable::Rela,
    )?;
    apply_table(
        image,
        name,
        base,
        data_off,
        size,
        dynamic,
        defs,
        bindings,
        &dynamic.jmprel,
        RelocTable::JumpSlot,
    )?;
    apply_relr(image, name, base, data_off, size, &dynamic.relr)
}

#[allow(clippy::too_many_arguments)]
fn apply_table(
    image: &mut [u8],
    name: ModuleName,
    base: u64,
    data_off: u64,
    size: u64,
    dynamic: &Dynamic,
    defs: &Definitions,
    bindings: RelocationBindings<'_>,
    relas: &[Rela],
    table: RelocTable,
) -> Result<(), LoadError> {
    for (index, rela) in relas.iter().enumerate() {
        if !in_data(data_off, size, rela.offset) {
            return Err(LoadError::Relocation {
                name,
                table,
                index: index as u64,
                offset: rela.offset,
            });
        }
        let value = reloc_value(name, base, dynamic, defs, bindings, rela, index as u64)?;
        if !write_u64(image, rela.offset, value) {
            return Err(LoadError::Relocation {
                name,
                table,
                index: index as u64,
                offset: rela.offset,
            });
        }
    }
    Ok(())
}

fn reloc_value(
    name: ModuleName,
    base: u64,
    dynamic: &Dynamic,
    defs: &Definitions,
    bindings: RelocationBindings<'_>,
    rela: &Rela,
    index: u64,
) -> Result<u64, LoadError> {
    if rela.reloc_type == R_AARCH64_RELATIVE {
        return Ok(base.wrapping_add(rela.addend as u64));
    }
    if !matches!(
        rela.reloc_type,
        R_AARCH64_ABS64 | R_AARCH64_GLOB_DAT | R_AARCH64_JUMP_SLOT
    ) {
        return Err(LoadError::RelocationType {
            name,
            index,
            reloc_type: rela.reloc_type,
        });
    }
    if rela.symbol == 0 || u64::from(rela.symbol) >= dynamic.symbols.len() as u64 {
        return Err(LoadError::SymbolIndex {
            name,
            index,
            symbol: rela.symbol,
        });
    }
    let target = bind(
        name,
        &dynamic.symbols,
        rela.symbol,
        base,
        defs,
        bindings,
        rela.reloc_type == R_AARCH64_JUMP_SLOT,
    )?;
    Ok(match target {
        Target::Weak => 0,
        Target::Address(address) => address.wrapping_add(rela.addend as u64),
    })
}

fn apply_relr(
    image: &mut [u8],
    name: ModuleName,
    base: u64,
    data_off: u64,
    size: u64,
    relr: &[u64],
) -> Result<(), LoadError> {
    let mut where_next = 0u64;
    for (index, entry) in relr.iter().copied().enumerate() {
        if entry & 1 == 0 {
            write_relative(image, name, base, data_off, size, entry, index as u64)?;
            where_next = entry.wrapping_add(8);
            continue;
        }
        for bit in 0..63 {
            if (entry >> (bit + 1)) & 1 == 1 {
                let offset = where_next.wrapping_add(8 * bit);
                write_relative(image, name, base, data_off, size, offset, index as u64)?;
            }
        }
        where_next = where_next.wrapping_add(63 * 8);
    }
    Ok(())
}

fn write_relative(
    image: &mut [u8],
    name: ModuleName,
    base: u64,
    data_off: u64,
    size: u64,
    offset: u64,
    index: u64,
) -> Result<(), LoadError> {
    if !in_data(data_off, size, offset) {
        return Err(LoadError::Relocation {
            name,
            table: RelocTable::Relr,
            index,
            offset,
        });
    }
    let addend = read_u64(image, offset).ok_or(LoadError::Relocation {
        name,
        table: RelocTable::Relr,
        index,
        offset,
    })?;
    if !write_u64(image, offset, base.wrapping_add(addend)) {
        return Err(LoadError::Relocation {
            name,
            table: RelocTable::Relr,
            index,
            offset,
        });
    }
    Ok(())
}

fn in_data(data_off: u64, size: u64, offset: u64) -> bool {
    size >= 8 && offset >= data_off && offset <= size - 8
}

/// Every non-jump reference to `nnMain` holds the guest definition.
pub(crate) fn check_identity(
    layout: &[LayoutEntry],
    images: &[NsoImage],
    dynamics: &[Dynamic],
    defs: &Definitions,
) -> Result<(), LoadError> {
    let Some(real) = defs.get(b"nnMain") else {
        return Err(LoadError::IdentityMissing);
    };
    let mut refs = 0u64;
    for ((entry, image), dynamic) in layout.iter().zip(images).zip(dynamics) {
        for rela in dynamic.rela.iter().chain(&dynamic.jmprel) {
            if rela.reloc_type == R_AARCH64_RELATIVE || rela.reloc_type == R_AARCH64_JUMP_SLOT {
                continue;
            }
            let Some(symbol) = dynamic.symbols.get(rela.symbol as usize) else {
                continue;
            };
            if symbol.name.as_slice() != b"nnMain" {
                continue;
            }
            let actual = read_u64(&image.bytes, rela.offset)
                .ok_or(LoadError::Dynamic { name: entry.name })?;
            if actual != real {
                return Err(LoadError::IdentityMismatch {
                    name: entry.name,
                    offset: rela.offset,
                    actual,
                    expected: real,
                });
            }
            refs += 1;
        }
    }
    if refs == 0 {
        return Err(LoadError::IdentityAbsent);
    }
    Ok(())
}
