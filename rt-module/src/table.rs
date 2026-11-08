//! Symbol, RELA, and RELR arrays named by the dynamic section.

use crate::bytes::{cstr, read_i64, read_u32, read_u64};
use crate::dynamic::{Rela, Symbol};
use crate::error::LoadError;
use crate::record::ModuleName;

pub(crate) fn symbols(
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

pub(crate) fn relas(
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

pub(crate) fn words(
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
