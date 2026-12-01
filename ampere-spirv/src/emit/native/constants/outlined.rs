//! Static banks share guarded loads without duplicating their cold failure CFG.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::{FunctionControl, StorageClass};
use rspirv2::operand::IdRef;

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
        let latch = self.native_fault_latch()?;
        let native = self.native.as_ref().unwrap();
        if native.fault_capture.is_some() {
            return None;
        }
        // Dynamic/invalid bank selection keeps its original executed path.
        let literal = self
            .uint_literal(bank)
            .filter(|&bank| bank < CBUF_COUNT as u32)?;
        let readonly = native.readonly_constant_banks & (1 << literal) != 0;
        let user_zero_bound = native.user_cbuf_end > 3 && (3..native.user_cbuf_end).contains(&literal);
        let index = match bytes {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => return None,
        } + 3 * usize::from(readonly)
            + 6 * usize::from(user_zero_bound);
        let load = if let Some(load) = self.native.as_ref().unwrap().constant_loads[index] {
            load
        } else {
            let ty = self.native.as_ref().unwrap().uint64;
            let fn_u64 = self.module.type_pointer(StorageClass::Function, ty);
            let load = Load {
                function: self.module.id(),
                signature: self.module.type_function_params(
                    self.uint_ty,
                    &[
                        ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.uint_ty,
                        self.fn_bool,
                        fn_u64,
                        self.fn_uint,
                        self.fn_uint,
                        self.fn_uint,
                    ],
                ),
            };
            self.native.as_mut().unwrap().constant_loads[index] = Some(load);
            load
        };
        // These are the entry's immutable descriptor snapshots. The helper
        // neither reloads metadata nor caches the mutable guest constant bytes.
        let (physical, size) = self.native_cbuf_descriptor(bank);
        let site = self.uconst(site);
        Some(self.module.call(
            self.uint_ty,
            load.function,
            &[
                physical,
                size,
                byte,
                bank,
                site,
                latch.hit,
                latch.guest,
                latch.site,
                latch.access,
                latch.bytes,
            ],
        ))
    }

    pub(in crate::emit) fn native_constant_loads_emit(&mut self) {
        let Some(n) = self.native.as_ref() else {
            return;
        };
        let (loads, ty) = (n.constant_loads, n.uint64);
        let fn_u64 = self.module.type_pointer(StorageClass::Function, ty);
        for (index, load) in loads.into_iter().enumerate() {
            let Some(load) = load else { continue };
            let bytes = 1 << (index % 3);
            let readonly = (index / 3) % 2 == 1;
            let user_zero_bound = index >= 6;
            self.module.function_control(
                load.function,
                self.uint_ty,
                load.signature,
                FunctionControl::DontInline,
            );
            let physical = self.module.parameter(ty);
            let size = self.module.parameter(self.uint_ty);
            let byte = self.module.parameter(self.uint_ty);
            let bank = self.module.parameter(self.uint_ty);
            let site = self.module.parameter(self.uint_ty);
            let latch = faults::Latch {
                hit: self.module.parameter(self.fn_bool),
                guest: self.module.parameter(fn_u64),
                site: self.module.parameter(self.fn_uint),
                access: self.module.parameter(self.fn_uint),
                bytes: self.module.parameter(self.fn_uint),
            };
            self.module.label();
            let width = self.uconst(bytes);
            let bounds = self.native_cbuf_bounds(size, byte, bytes);
            let read = self.module.id();
            let failed = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(bounds.valid, read, failed);
            self.module.label_id(read);
            let offset = self.native_widen(byte);
            let at = self.native_add(physical, offset);
            let n = self.native.as_ref().unwrap();
            let (scalar, pointer) = match bytes {
                1 => (n.uint8, n.ptr8),
                2 => (n.uint16, n.ptr16),
                _ => (self.uint_ty, n.ptr32),
            };
            let word = self.native_cbuf_memory_read(scalar, pointer, at, bytes, readonly);
            let word = if bytes < 4 {
                spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(word))
            } else {
                word
            };
            self.module.branch(done);
            self.module.label_id(failed);
            let guest = self.native_pair(byte, bank);
            let access = self.uconst(ACCESS_READ | ACCESS_CONSTANT);
            if user_zero_bound {
                let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, size, self.zero);
                let zero_bound = if bounds.aligned == self.true_id {
                    present
                } else {
                    spv_binary!(
                        self.module,
                        OpLogicalAnd,
                        self.bool_ty,
                        present,
                        bounds.aligned
                    )
                };
                let report = spv_unary!(self.module, OpLogicalNot, self.bool_ty, zero_bound);
                self.native_fault_latch_cond_into(latch, report, guest, width, access, site);
            } else {
                self.native_fault_latch_into(latch, guest, width, access, site);
            }
            self.module.branch(done);
            self.module.label_id(done);
            let result = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(word), IdRef::from(read)), (IdRef::from(self.zero), IdRef::from(failed))].into_iter().collect());
            self.module.emit(OpReturnValue {
                value: IdRef::from(result),
            });
            self.module.function_end();
        }
    }
}
