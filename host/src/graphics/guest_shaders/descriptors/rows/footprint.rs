//! Borrow allocation identities only for the duration of one diagnostic sample.
use super::*;
use crate::graphics::guest_shaders::footprint::Footprint;
use std::mem::{size_of, size_of_val};
const ARC: usize = 2 * size_of::<usize>();
impl<V> CatalogueRows<V> {
    pub(in crate::graphics::guest_shaders) fn measure(&self, out: &mut Footprint) {
        if !out.shared(
            self as *const Self as usize,
            size_of::<Self>() + ARC + self.entries.pages.capacity() * size_of::<Arc<RowPage<V>>>(),
            0,
        ) {
            return;
        }
        out.shared(
            self.keys.as_ptr() as usize,
            size_of_val(self.keys.as_ref()) + ARC,
            0,
        );
        out.shared(
            Arc::as_ptr(&self.native_publication) as usize,
            size_of_val(self.native_publication.as_ref()) + ARC,
            0,
        );
        self.packed.measure(out);
        for page in &self.entries.pages {
            if let Some(complete) = page.complete.get() {
                complete.visit_metadata(&mut |id, bytes, opaque| out.native(id, bytes, opaque));
            }
            if out.shared(
                Arc::as_ptr(page) as usize,
                size_of::<RowPage<V>>() + ARC + size_of_val(page.entries.as_ref()),
                0,
            ) && let Some(native) = page.native.get()
            {
                out.native(
                    native.as_ptr() as usize,
                    size_of_val(native.as_ref()) + ARC,
                    0,
                );
            }
        }
        if let Some(native) = self.native.get() {
            native.visit_metadata(&mut |id, bytes, opaque| out.native(id, bytes, opaque));
        }
        if let Some(complete) = self.complete.get() {
            complete.visit_metadata(&mut |id, bytes, opaque| out.native(id, bytes, opaque));
        }
    }
}
impl PackedRows {
    fn measure(&self, out: &mut Footprint) {
        nvn::metadata::ScalarOwner::visit_metadata(self, &mut |id, bytes, opaque| {
            out.shared(id, bytes, opaque)
        });
    }
}
impl nvn::metadata::ScalarOwner for PackedRows {
    fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        let values = self.values.lock().unwrap();
        if !visit(
            self as *const Self as usize,
            size_of::<Self>() + ARC + values.capacity() * size_of::<(u32, Arc<[u8]>)>(),
            0,
        ) {
            return;
        }
        visit(
            self.keys.as_ptr() as usize,
            size_of_val(self.keys.as_ref()) + ARC,
            0,
        );
        if let Some(policies) = &self.policies {
            visit(
                policies.as_ptr() as usize,
                size_of_val(policies.as_ref()) + ARC,
                0,
            );
        }
        for (_, bytes) in values.iter() {
            visit(bytes.as_ptr() as usize, bytes.len() + ARC, 0);
        }
        self.arrays.visit_metadata(visit);
    }
}
impl SamplerRows {
    fn measure(&self, out: &mut Footprint) {
        if !out.shared(
            self as *const Self as usize,
            size_of::<Self>() + ARC + self.modes.capacity() * size_of::<[u8; 3]>(),
            self.entries.len() * (size_of::<u32>() + size_of::<[u8; 44]>()),
        ) {
            return;
        }
        if let Some(packed) = &self.packed {
            packed.measure(out);
        }
        if let Some(native) = self.native.get() {
            native.visit_metadata(&mut |id, bytes, opaque| out.native(id, bytes, opaque));
        }
    }
}
impl Descriptors<CheckedView> {
    pub(in crate::graphics::guest_shaders) fn measure(&self, out: &mut Footprint) {
        out.private += self.images.capacity() * size_of::<Group<CheckedView>>();
        for group in &self.images {
            out.private += group.declaration.instructions.capacity() * size_of::<u32>();
            match &group.elements {
                Rows::Direct(rows) => {
                    out.opaque += rows.len() * (size_of::<u32>() + size_of::<(CheckedView, u32)>())
                }
                Rows::Catalogue(rows) => rows.measure(out),
            }
        }
        if let Some((_, rows)) = &self.samplers {
            rows.measure(out);
        }
    }
}
