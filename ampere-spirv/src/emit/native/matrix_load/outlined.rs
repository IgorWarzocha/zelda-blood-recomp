//! Cold scalar matrix-load guards share code without moving warp operations.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::FunctionControl;
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Load {
    function: u32,
    signature: u32,
}

impl Gen {
    pub(super) fn native_outlined_matrix_read(&mut self, address: u32, bytes: u32) -> Option<u32> {
        let n = self.native.as_ref().unwrap();
        if n.fault_capture.is_some() || n.shared == 0 {
            // Elected capture must observe the original intermediate registers.
            return None;
        }
        let index = match bytes {
            2 => 0,
            4 => 1,
            _ => return None,
        };
        let load = if let Some(load) = n.matrix_loads[index] {
            load
        } else {
            let ty = n.uint64;
            let load = Load {
                function: self.module.id(),
                signature: self
                    .module
                    .type_function_params(self.uint_ty, &[self.uint_ty, ty, self.uint_ty]),
            };
            self.native.as_mut().unwrap().matrix_loads[index] = Some(load);
            load
        };
        // The entry owns this immutable snapshot. Passing it explicitly keeps
        // entry SSA and architectural registers outside the helper function.
        let fault = self.native_root64(ROOT_FAULT_WORD);
        let site = self.uconst(self.native.as_ref().unwrap().site);
        Some(
            self.module
                .call(self.uint_ty, load.function, &[address, fault, site]),
        )
    }

    pub(in crate::emit) fn native_matrix_loads_emit(&mut self) {
        let Some(n) = self.native.as_ref() else {
            return;
        };
        let (loads, ty, size) = (n.matrix_loads, n.uint64, n.shared_bytes);
        for (index, load) in loads.into_iter().enumerate() {
            let Some(load) = load else { continue };
            let bytes = 2 << index;
            self.module.function_control(
                load.function,
                self.uint_ty,
                load.signature,
                FunctionControl::DontInline,
            );
            let address = self.module.parameter(self.uint_ty);
            let fault = self.module.parameter(ty);
            let site = self.module.parameter(self.uint_ty);
            self.module.label();
            let mask = self.uconst(bytes - 1);
            let alignment = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, self.zero);
            let bounded = if size >= bytes {
                let limit = self.uconst(size - bytes);
                spv_binary!(self.module, OpULessThanEqual, self.bool_ty, address, limit)
            } else {
                self.false_id
            };
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, aligned, bounded);
            let read = self.module.id();
            let failed = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(valid, read, failed);
            self.module.label_id(failed);
            let guest = self.native_widen(address);
            let width = self.uconst(bytes);
            let access = self.uconst(ACCESS_READ | ACCESS_SHARED);
            self.native_fault_report(fault, guest, width, access, site);
            self.module.branch(done);
            self.module.label_id(read);
            // Keep the exact Workgroup visibility flags and halfword extraction.
            let word = self.native_matrix_shared_word(address, bytes);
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
