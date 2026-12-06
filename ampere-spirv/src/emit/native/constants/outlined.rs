//! Static banks share guarded loads without passing Function latch pointers.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::FunctionControl;
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Load {
    function: u32,
    signature: u32,
    result_ty: u32,
}

impl Gen {
    pub(super) fn native_outlined_cbuf(
        &mut self,
        bank: u32,
        byte: u32,
        site: u32,
        bytes: u32,
    ) -> Option<u32> {
        let native = self.native.as_ref().unwrap();
        let fault_reporting = native.fault_reporting;
        if native.fault_capture.is_some()
            || (fault_reporting && self.native_fault_latch().is_none())
        {
            return None;
        }
        // Dynamic/invalid bank selection keeps its original executed path.
        let literal = self
            .uint_literal(bank)
            .filter(|&bank| bank < CBUF_COUNT as u32)?;
        let readonly = native.readonly_constant_banks & (1 << literal) != 0;
        let user_zero_bound = fault_reporting
            && native.user_cbuf_end > 3
            && (3..native.user_cbuf_end).contains(&literal);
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
            let result_ty = if fault_reporting {
                self.module.type_struct(&[self.uint_ty, self.bool_ty])
            } else {
                self.uint_ty
            };
            let load = Load {
                function: self.module.id(),
                signature: self
                    .module
                    .type_function_params(result_ty, &[ty, self.uint_ty, self.uint_ty]),
                result_ty,
            };
            self.native.as_mut().unwrap().constant_loads[index] = Some(load);
            load
        };
        let (physical, size) = self.native_cbuf_descriptor(bank);
        if !fault_reporting {
            return Some(
                self.module
                    .call(load.result_ty, load.function, &[physical, size, byte]),
            );
        }
        // Return `(word, faulted)` by value instead of passing Function-class
        // latch pointers so `spirv-opt`/NIR `mem2reg` promotes all latch vars.
        let packed = self
            .module
            .call(load.result_ty, load.function, &[physical, size, byte]);
        let word = self.module.extract(self.uint_ty, packed, 0);
        let faulted = self.module.extract(self.bool_ty, packed, 1);
        let report = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(faulted, report, done);
        self.module.label_id(report);
        let address = self.native_pair(byte, bank);
        self.native_fault(address, bytes, ACCESS_READ | ACCESS_CONSTANT, site);
        self.module.branch(done);
        self.module.label_id(done);
        Some(word)
    }

    pub(in crate::emit) fn native_constant_loads_emit(&mut self) {
        let Some(n) = self.native.as_ref() else {
            return;
        };
        let (loads, ty, fault_reporting) = (n.constant_loads, n.uint64, n.fault_reporting);
        for (index, load) in loads.into_iter().enumerate() {
            let Some(load) = load else { continue };
            let bytes = 1 << (index % 3);
            let readonly = (index / 3) % 2 == 1;
            let user_zero_bound = index >= 6;
            self.module.function_control(
                load.function,
                load.result_ty,
                load.signature,
                FunctionControl::DontInline,
            );
            let physical = self.module.parameter(ty);
            let size = self.module.parameter(self.uint_ty);
            let byte = self.module.parameter(self.uint_ty);
            self.module.label();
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
            let faulted = if !fault_reporting {
                0
            } else if user_zero_bound {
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
                spv_unary!(self.module, OpLogicalNot, self.bool_ty, zero_bound)
            } else {
                self.true_id
            };
            self.module.branch(done);
            self.module.label_id(done);
            let result = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(word), IdRef::from(read)), (IdRef::from(self.zero), IdRef::from(failed))].into_iter().collect());
            let returned = if fault_reporting {
                let did_fault = spv_result!(self.module, OpPhi, self.bool_ty, pair_id_ref_id_ref: [(IdRef::from(self.false_id), IdRef::from(read)), (IdRef::from(faulted), IdRef::from(failed))].into_iter().collect());
                self.module.construct(load.result_ty, &[result, did_fault])
            } else {
                result
            };
            self.module.emit(OpReturnValue {
                value: IdRef::from(returned),
            });
            self.module.function_end();
        }
    }
}
