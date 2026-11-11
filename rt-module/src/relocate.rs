//! Data-segment writes for RELA and packed RELR relative relocations.
//!
//! Symbolic RELA relocations, including jump slots, store the resolved symbol
//! plus its addend. Undefined weak symbols remain zero.

use crate::bindings::RelocationBindings;
use crate::bytes::write_u64;
use crate::dynamic::{
    Dynamic, R_AARCH64_ABS64, R_AARCH64_GLOB_DAT, R_AARCH64_JUMP_SLOT, R_AARCH64_RELATIVE, Rela,
};
use crate::error::{LoadError, RelocTable};
use crate::record::ModuleName;
use crate::resolve::{self, Definitions, Target};

pub(crate) fn apply(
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
    let target = resolve::bind(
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
    let addend = crate::bytes::read_u64(image, offset).ok_or(LoadError::Relocation {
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
