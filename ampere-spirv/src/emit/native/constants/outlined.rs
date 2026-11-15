//! Static banks share guarded loads without duplicating their cold failure CFG.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Load {
    function: u32,
    signature: u32,
}

impl Gen {
    pub(super) fn native_outlined_cbuf(
        &mut self,
        bank: u32,
        byte: u32,
        site: u32,
        bytes: u32,
    ) -> Option<u32> {
        if self.native.as_ref().unwrap().fault_capture.is_some()
            || !(0..CBUF_COUNT as u32).any(|literal| self.uints.get(&literal) == Some(&bank))
        {
            // Dynamic/invalid bank selection and elected register capture keep
            // their original executed path and architectural snapshot location.
            return None;
        }
        let index = match bytes {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => return None,
        };
        let load = if let Some(load) = self.native.as_ref().unwrap().constant_loads[index] {
            load
        } else {
            let ty = self.native.as_ref().unwrap().uint64;
            let load = Load {
                function: self.module.id(),
                signature: self.module.type_function_params(
                    self.uint_ty,
                    &[
                        ty,
                        self.uint_ty,
                        self.uint_ty,
                        ty,
                        self.uint_ty,
                        self.uint_ty,
                    ],
                ),
            };
            self.native.as_mut().unwrap().constant_loads[index] = Some(load);
            load
        };
        // These are the entry's immutable descriptor snapshots. The helper
        // neither reloads metadata nor caches the mutable guest constant bytes.
        let (physical, size) = self.native_cbuf_descriptor(bank);
        let fault = self.native_root64(ROOT_FAULT_WORD);
        let site = self.uconst(site);
        Some(self.module.with_id(
            57,
            self.uint_ty,
            &[load.function, physical, size, byte, fault, bank, site],
        ))
    }

    pub(in crate::emit) fn native_constant_loads_emit(&mut self) {
        let Some(n) = self.native.as_ref() else {
            return;
        };
        let (loads, ty) = (n.constant_loads, n.uint64);
        for (index, load) in loads.into_iter().enumerate() {
            let Some(load) = load else { continue };
            let bytes = 1 << index;
            self.module
                .function_control(load.function, self.uint_ty, load.signature, 2);
            let physical = self.module.with_id(55, ty, &[]);
            let size = self.module.with_id(55, self.uint_ty, &[]);
            let byte = self.module.with_id(55, self.uint_ty, &[]);
            let fault = self.module.with_id(55, ty, &[]);
            let bank = self.module.with_id(55, self.uint_ty, &[]);
            let site = self.module.with_id(55, self.uint_ty, &[]);
            self.module.label();
            let width = self.uconst(bytes);
            let size_ok = self.module.with_id(174, self.bool_ty, &[size, width]);
            let limit = self.module.with_id(130, self.uint_ty, &[size, width]);
            let offset_ok = self.module.with_id(178, self.bool_ty, &[byte, limit]);
            let valid = self
                .module
                .with_id(167, self.bool_ty, &[size_ok, offset_ok]);
            let zero64 = self.native_u64(0);
            let present = self.module.with_id(171, self.bool_ty, &[physical, zero64]);
            let valid = self.module.with_id(167, self.bool_ty, &[valid, present]);
            let mask = self.uconst(bytes - 1);
            let low = self.module.with_id(199, self.uint_ty, &[byte, mask]);
            let aligned = self.module.with_id(170, self.bool_ty, &[low, self.zero]);
            let valid = self.module.with_id(167, self.bool_ty, &[valid, aligned]);
            let read = self.module.id();
            let failed = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(valid, read, failed);
            self.module.label_id(read);
            let offset = self.native_widen(byte);
            let at = self.native_add(physical, offset);
            let n = self.native.as_ref().unwrap();
            let (scalar, pointer) = match bytes {
                1 => (n.uint8, n.ptr8),
                2 => (n.uint16, n.ptr16),
                _ => (self.uint_ty, n.ptr32),
            };
            let pointer = self.module.with_id(120, pointer, &[at]);
            let word = self.module.load_aligned(scalar, pointer, bytes);
            let word = if bytes < 4 {
                self.module.with_id(113, self.uint_ty, &[word])
            } else {
                word
            };
            self.module.branch(done);
            self.module.label_id(failed);
            let guest = self.native_pair(byte, bank);
            let access = self.uconst(ACCESS_READ | ACCESS_CONSTANT);
            self.native_fault_report(fault, guest, width, access, site);
            self.module.branch(done);
            self.module.label_id(done);
            let result = self
                .module
                .with_id(245, self.uint_ty, &[word, read, self.zero, failed]);
            self.module.code(254, &[result]);
            self.module.function_end();
        }
    }
}
