//! Inline scalar global accesses in `main` so Function latch variables never escape.
use super::*;

impl Gen {
    /// Keep scalar global checks inline in `main` rather than passing Function
    /// latch pointers into a `DontInline` helper (which blocks `spirv-opt`/NIR
    /// `mem2reg` from promoting all five fault-latch variables to SSA). RADV
    /// unconditionally inlines helpers anyway, and the inline path avoids both
    /// the extra branch and a spurious pre-load of the destination register.
    pub(super) fn native_outlined_global_component(
        &mut self,
        _guest: u32,
        _physical: u32,
        _data: u8,
        _kind: u32,
        _store: bool,
        _cta_scope: Option<u32>,
        _site: u32,
    ) -> bool {
        false
    }
}
