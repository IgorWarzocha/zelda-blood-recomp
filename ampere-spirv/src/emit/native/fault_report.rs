//! One first-fault election and payload writer, shared by every executed access.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::FunctionControl;
use rspirv2::operand::{IdMemorySemantics, IdRef, IdScope};

#[derive(Clone, Copy)]
pub(super) struct Reporter {
    function: u32,
    signature: u32,
}

impl Gen {
    /// Every argument is an emitted value. The returned election result belongs
    /// to this exact access; callers capture architectural operands themselves.
    pub(super) fn native_fault_report(
        &mut self,
        address: u32,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) -> u32 {
        let reporter = if let Some(reporter) = self.native.as_ref().unwrap().fault_report {
            reporter
        } else {
            let ty = self.native.as_ref().unwrap().uint64;
            let reporter = Reporter {
                function: self.module.id(),
                signature: self.module.type_function_params(
                    self.bool_ty,
                    &[ty, ty, self.uint_ty, self.uint_ty, self.uint_ty],
                ),
            };
            self.native.as_mut().unwrap().fault_report = Some(reporter);
            reporter
        };
        self.module.call(
            self.bool_ty,
            reporter.function,
            &[address, guest, bytes, access, site],
        )
    }

    pub(in crate::emit) fn native_fault_report_emit(&mut self) {
        let Some(reporter) = self.native.as_ref().and_then(|n| n.fault_report) else {
            return;
        };
        let n = self.native.as_ref().unwrap();
        let (ty, ptr32) = (n.uint64, n.ptr32);
        self.module.function_control(
            reporter.function,
            self.bool_ty,
            reporter.signature,
            FunctionControl::DontInline,
        );
        let address = self.module.parameter(ty);
        let guest = self.module.parameter(ty);
        let bytes = self.module.parameter(self.uint_ty);
        let access = self.module.parameter(self.uint_ty);
        let site = self.module.parameter(self.uint_ty);
        self.module.label();
        let four = self.native_u64(4);
        let count_address = self.native_add(address, four);
        let pointer = spv_result!(self.module, OpConvertUToPtr, ptr32, integer_value: IdRef::from(count_address));
        let scope = self.uconst(1); // Device
        let semantics = self.uconst(0); // Completion orders the payload.
        let old = spv_result!(self.module, OpAtomicIAdd, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(self.one));
        let first = spv_binary!(self.module, OpIEqual, self.bool_ty, old, self.zero);
        let write = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(first, write, done);
        self.module.label_id(write);
        let shift = self.native_u64(32);
        let high = spv_shift!(self.module, OpShiftRightLogical, ty, guest, shift);
        let low =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(guest));
        let high =
            spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(high));
        for (word, value) in [(2, low), (3, high), (4, site), (5, access), (6, bytes)] {
            let offset = self.native_u64(word * 4);
            let at = self.native_add(address, offset);
            let pointer =
                spv_result!(self.module, OpConvertUToPtr, ptr32, integer_value: IdRef::from(at));
            self.module.store_aligned(pointer, value, 4);
        }
        self.module.branch(done);
        self.module.label_id(done);
        self.module.emit(OpReturnValue {
            value: IdRef::from(first),
        });
        self.module.function_end();
    }
}
