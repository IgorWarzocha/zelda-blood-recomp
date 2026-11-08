//! Guest definitions in load order, then host overrides and jump-slot observers.

use std::collections::HashMap;

use crate::bindings::RelocationBindings;
use crate::dynamic::{Dynamic, Symbol};
use crate::error::LoadError;
use crate::record::{LayoutEntry, ModuleName};

pub(crate) struct Definitions {
    first: HashMap<Vec<u8>, u64>,
}

impl Definitions {
    pub(crate) fn get(&self, name: &[u8]) -> Option<u64> {
        self.first.get(name).copied()
    }

    pub(crate) fn into_table(self) -> crate::symbols::SymbolTable {
        crate::symbols::SymbolTable::from_map(self.first)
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

pub(crate) enum Target {
    Address(u64),
    Weak,
}

pub(crate) fn bind(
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
        if let Some(address) = find(bindings.observers, &symbol.name) {
            return Ok(Target::Address(address));
        }
    }
    if let Some(address) = find(bindings.overrides, &symbol.name) {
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

fn find(symbols: &[crate::bindings::HostSymbol<'_>], name: &[u8]) -> Option<u64> {
    symbols
        .iter()
        .find(|symbol| symbol.name.as_bytes() == name)
        .map(|symbol| symbol.address.get())
}
