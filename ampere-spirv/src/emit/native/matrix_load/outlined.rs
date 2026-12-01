//! Production LDSM slow arms collapse into a single shared-bounds fault latch
//! instead of outlining per-element shared loads (which RADV always inlined).
use super::*;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Load;

impl Gen {
    pub(in crate::emit) fn native_matrix_loads_emit(&mut self) {
        if let Some(n) = self.native.as_ref() {
            let _ = n.matrix_loads;
        }
    }
}
