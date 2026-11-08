//! MOD0 and the dynamic tags that point at the symbol and relocation tables.

use crate::bytes::{read_i32, read_u32, read_u64};
use crate::error::LoadError;
use crate::hash;
use crate::record::ModuleName;
use crate::table;

pub(crate) const R_AARCH64_ABS64: u32 = 257;
pub(crate) const R_AARCH64_GLOB_DAT: u32 = 1025;
pub(crate) const R_AARCH64_JUMP_SLOT: u32 = 1026;
pub(crate) const R_AARCH64_RELATIVE: u32 = 1027;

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
    pub(crate) fn defined(&self) -> bool {
        self.shndx != 0
    }

    pub(crate) fn weak(&self) -> bool {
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
    let nsyms = hash::symbol_count(image, tags.hash, tags.gnu_hash, name)?;
    if nsyms > image.len() as u64 / 24 {
        return Err(LoadError::Dynamic { name });
    }
    let symtab = tags.symtab.ok_or(LoadError::Dynamic { name })?;
    let strtab = tags.strtab.ok_or(LoadError::Dynamic { name })?;
    let symbols = table::symbols(image, name, symtab, strtab, nsyms)?;
    let rela = table::relas(image, name, tags.rela, tags.relasz.unwrap_or(0))?;
    let jmprel = table::relas(image, name, tags.jmprel, tags.pltrelsz.unwrap_or(0))?;
    let relr = table::words(image, name, tags.relr, tags.relrsz.unwrap_or(0))?;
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
        assign(&mut tags, tag, value);
    }
    Ok(tags)
}

fn assign(tags: &mut Tags, tag: u64, value: u64) {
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
        _ => return,
    };
    *slot = Some(value);
}
