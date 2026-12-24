//! MOD0 dynamic parsing, symbol resolution, RELA/JMPREL/RELR relocation, and
//! `nnMain` identity checking backed by `blood/rt_module`.

use std::collections::HashMap;

use blood_ffi::rt_module as zb;

use crate::nso::NsoImage;
use crate::{HostSymbol, LayoutEntry, LoadError, ModuleName, RelocTable, RelocationBindings};

pub(crate) struct Dynamic {
    pub info: zb::DynamicInfo,
    pub symbols: Vec<zb::SymEntry>,
}

pub(crate) fn parse(image: &[u8], name: ModuleName) -> Result<Dynamic, LoadError> {
    let info = zb::parse_dynamic(image).map_err(|(code, err_idx)| match code {
        zb::ELF_ERR_MISSING_MOD0 => LoadError::MissingMod0 { name },
        zb::ELF_ERR_SYMBOL_NAME => LoadError::SymbolName {
            name,
            index: err_idx as u32,
        },
        _ => LoadError::Dynamic { name },
    })?;
    let symbols = zb::read_symbols(image, &info).ok_or(LoadError::Dynamic { name })?;
    Ok(Dynamic { info, symbols })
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

pub(crate) fn definitions(
    layout: &[LayoutEntry],
    images: &[NsoImage],
    dynamics: &[Dynamic],
) -> Definitions {
    let mut first = HashMap::new();
    for ((entry, image), dynamic) in layout.iter().zip(images).zip(dynamics) {
        for sym in &dynamic.symbols {
            if sym.shndx == 0 || sym.name_len == 0 {
                continue;
            }
            let start = sym.name_off as usize;
            let end = start + sym.name_len as usize;
            let name = &image.bytes[start..end];
            let address = entry.base.get().wrapping_add(sym.value);
            first.entry(name.to_vec()).or_insert(address);
        }
    }
    Definitions { first }
}

fn find_host(symbols: &[HostSymbol<'_>], name: &[u8]) -> Option<u64> {
    symbols
        .iter()
        .find(|symbol| symbol.name.as_bytes() == name)
        .map(|symbol| symbol.address.get())
}

fn resolve_symbols(
    image: &[u8],
    base: u64,
    syms: &[zb::SymEntry],
    defs: &Definitions,
    bindings: RelocationBindings<'_>,
    jump: bool,
) -> (Vec<u64>, Vec<u8>) {
    let mut addrs = Vec::with_capacity(syms.len());
    let mut kinds = Vec::with_capacity(syms.len());
    for sym in syms {
        let start = sym.name_off as usize;
        let name = &image[start..start + sym.name_len as usize];
        if jump && let Some(address) = find_host(bindings.observers, name) {
            addrs.push(address);
            kinds.push(1);
            continue;
        }
        if let Some(address) = find_host(bindings.overrides, name) {
            addrs.push(address);
            kinds.push(1);
            continue;
        }
        if sym.shndx != 0 {
            addrs.push(base.wrapping_add(sym.value));
            kinds.push(1);
            continue;
        }
        if let Some(address) = defs.get(name) {
            addrs.push(address);
            kinds.push(1);
            continue;
        }
        if (sym.info >> 4) == 2 {
            addrs.push(0);
            kinds.push(2);
            continue;
        }
        addrs.push(0);
        kinds.push(0);
    }
    (addrs, kinds)
}

fn map_reloc_err(
    err: zb::RelocErr,
    name: ModuleName,
    table: RelocTable,
    image: &[u8],
    syms: &[zb::SymEntry],
) -> LoadError {
    match err.code {
        zb::REL_ERR_TYPE => LoadError::RelocationType {
            name,
            index: err.index,
            reloc_type: err.reloc_type,
        },
        zb::REL_ERR_SYM_INDEX => LoadError::SymbolIndex {
            name,
            index: err.index,
            symbol: err.symbol,
        },
        zb::REL_ERR_UNRESOLVED => {
            let sym = &syms[err.symbol as usize];
            let start = sym.name_off as usize;
            let bytes = &image[start..start + sym.name_len as usize];
            LoadError::Unresolved {
                name,
                symbol: String::from_utf8_lossy(bytes).into_owned(),
            }
        }
        _ => LoadError::Relocation {
            name,
            table,
            index: err.index,
            offset: err.offset,
        },
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn relocate(
    image: &mut [u8],
    name: ModuleName,
    base: u64,
    data_off: u64,
    dynamic: &Dynamic,
    defs: &Definitions,
    bindings: RelocationBindings<'_>,
) -> Result<(), LoadError> {
    if dynamic.info.rela_count > 0 {
        let (addrs, kinds) = resolve_symbols(image, base, &dynamic.symbols, defs, bindings, false);
        zb::apply_rela_table(
            image,
            base,
            data_off,
            dynamic.info.rela,
            dynamic.info.rela_count,
            dynamic.symbols.len() as u64,
            &addrs,
            &kinds,
        )
        .map_err(|err| map_reloc_err(err, name, RelocTable::Rela, image, &dynamic.symbols))?;
    }
    if dynamic.info.jmprel_count > 0 {
        let (addrs, kinds) = resolve_symbols(image, base, &dynamic.symbols, defs, bindings, true);
        zb::apply_rela_table(
            image,
            base,
            data_off,
            dynamic.info.jmprel,
            dynamic.info.jmprel_count,
            dynamic.symbols.len() as u64,
            &addrs,
            &kinds,
        )
        .map_err(|err| map_reloc_err(err, name, RelocTable::JumpSlot, image, &dynamic.symbols))?;
    }
    zb::apply_relr(
        image,
        base,
        data_off,
        dynamic.info.relr,
        dynamic.info.relr_count,
    )
    .map_err(|err| map_reloc_err(err, name, RelocTable::Relr, image, &dynamic.symbols))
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
        for (table_off, count) in [
            (dynamic.info.rela, dynamic.info.rela_count),
            (dynamic.info.jmprel, dynamic.info.jmprel_count),
        ] {
            match zb::check_nnmain_identity(&image.bytes, table_off, count, &dynamic.symbols, real)
            {
                Ok(n) => refs += n,
                Err((-2, offset, actual)) => {
                    return Err(LoadError::IdentityMismatch {
                        name: entry.name,
                        offset,
                        actual,
                        expected: real,
                    });
                }
                Err(_) => return Err(LoadError::Dynamic { name: entry.name }),
            }
        }
    }
    if refs == 0 {
        return Err(LoadError::IdentityAbsent);
    }
    Ok(())
}
