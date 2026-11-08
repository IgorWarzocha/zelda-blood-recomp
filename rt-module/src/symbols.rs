//! Defined dynamic symbols in load order.
//!
//! The first definition wins, which is what `ldr_symbol` returns.

use std::collections::HashMap;

use crate::record::GuestAddr;

/// Guest addresses of defined symbols. Load order decides the first one.
pub struct SymbolTable {
    first: HashMap<Vec<u8>, u64>,
}

impl SymbolTable {
    pub(crate) fn from_map(first: HashMap<Vec<u8>, u64>) -> Self {
        Self { first }
    }

    /// Build a table from `(name, guest address)` pairs. The first pair wins.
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

    /// Address of `name`, or `None` when no loaded module defines it.
    pub fn get(&self, name: &str) -> Option<GuestAddr> {
        self.first.get(name.as_bytes()).copied().map(GuestAddr::new)
    }
}
