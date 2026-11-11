//! Host addresses written in place of a guest symbol during relocation.

use crate::record::GuestAddr;

/// One host stand-in for a dynamic symbol name.
///
/// The address replaces the symbol; relocation then adds `r_addend`, including
/// on jump slots. Registering the host function stays with the host-callback crate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostSymbol<'a> {
    pub name: &'a str,
    pub address: GuestAddr,
}

/// Overrides apply to every relocation. Observers apply only to jump slots,
/// and they win over an override of the same name. The first matching name wins.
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
