//! Concrete retained metadata; never realize or validate a sampled resource.
use super::*;
use crate::graphics::guest_shaders::footprint::Footprint;
use std::mem::{size_of, size_of_val};
const ARC: usize = 2 * size_of::<usize>();
impl Material {
    pub(in crate::graphics::guest_shaders) fn measure(&self, out: &mut Footprint) {
        if !out.private(self as *const Self as usize, size_of::<Self>() + ARC) {
            return;
        }
        out.live += 1;
        self.descriptors.measure(out);
        if let Some(qualify) = &self.qualify {
            qualify.measure(out);
        }
        for native in self.native.iter().filter_map(OnceLock::get) {
            if out.private(
                native.materials.as_ptr() as usize,
                size_of_val(native.materials.as_ref()) + ARC,
            ) {
                for material in native.materials.iter() {
                    material.visit_metadata(&mut |id, bytes, opaque| out.native(id, bytes, opaque));
                }
            }
            if let Some(selector) = &native.selector {
                selector.measure(out);
            }
        }
        for lookup in self.directory.iter().filter_map(OnceLock::get) {
            out.private += lookup.template.capacity()
                + lookup.guards.capacity() * size_of::<(u64, u64)>()
                + lookup.rows.capacity() * size_of::<PhysicalSlice>();
            for slice in lookup.resident.iter().chain(lookup.rows.iter()) {
                // Slice payload, not the physical upload arena's allocation size.
                out.directory(slice.address(), slice.size());
            }
        }
        out.private += self.executables.capacity_bytes();
    }
}
