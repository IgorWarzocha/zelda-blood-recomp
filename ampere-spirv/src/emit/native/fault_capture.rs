//! One bounded tail-copy loop, not hundreds of physical stores per fault site.
use super::*;
use rspirv2::core::operands::{FunctionControl, StorageClass};
use rspirv2::operand::IdRef;

#[derive(Clone, Copy)]
pub(super) struct Writer {
    pub(super) function: u32,
    pub(super) array: u32,
    signature: u32,
}

pub(super) fn declare(module: &mut Module, uint: u32, uint64: u32) -> Writer {
    let count = module.constant(uint, (FAULT_CAPTURE_WORDS - 1) as u32);
    let array = module.type_array(uint, count);
    let void = module.type_void();
    Writer {
        function: module.id(),
        array,
        signature: module.type_function_params(void, &[uint64, array]),
    }
}

impl Gen {
    pub(in crate::emit) fn native_fault_capture_emit(&mut self) {
        let Some(native) = &self.native else { return };
        let Some(writer) = native.fault_capture else {
            return;
        };
        let (uint64, physical_pointer) = (native.uint64, native.ptr32);
        let array_pointer = self
            .module
            .type_pointer(StorageClass::Function, writer.array);
        // Preserve this sharing through SPIRV-Tools; the driver also sees the
        // bounded copy loop even when it lowers function calls by inlining.
        self.module.function_control(
            writer.function,
            self.void_ty,
            writer.signature,
            FunctionControl::DontInline,
        );
        let address = self.module.parameter(uint64);
        let snapshot = self.module.parameter(writer.array);
        self.module.label();
        let values = self.module.fn_var(array_pointer);
        let cursor = self.module.fn_var(self.fn_uint);
        self.module.store(values, snapshot);
        self.module.store(cursor, self.zero);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        let count = self.uconst((FAULT_CAPTURE_WORDS - 1) as u32);
        let offset = self.native_u64(((FAULT_WORDS + 1) * 4) as u64);
        let tail = self.native_add(address, offset);
        self.module.branch(head);
        self.module.label_id(head);
        let index = self.module.load(self.uint_ty, cursor);
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, index, count);
        // Keep the diagnostic cold path compact.
        let mut loop_control = rspirv2::core::operands::LoopControl::default();
        loop_control.set_dont_unroll(true);
        self.module.emit(rspirv2::core::inst::OpLoopMerge {
            merge_block: IdRef::from(done),
            continue_target: IdRef::from(next),
            loop_control,
        });
        self.module.branch_cond(more, body, done);
        self.module.label_id(body);
        let pointer = self.module.access_chain(self.fn_uint, values, &[index]);
        let value = self.module.load(self.uint_ty, pointer);
        let four = self.uconst(4);
        let byte = spv_binary!(self.module, OpIMul, self.uint_ty, index, four);
        let byte = self.native_widen(byte);
        let at = self.native_add(tail, byte);
        let pointer = spv_result!(self.module, OpConvertUToPtr, physical_pointer, integer_value: IdRef::from(at));
        self.module.store_aligned(pointer, value, 4);
        self.module.branch(next);
        self.module.label_id(next);
        let index = spv_binary!(self.module, OpIAdd, self.uint_ty, index, self.one);
        self.module.store(cursor, index);
        self.module.branch(head);
        self.module.label_id(done);
        // Marker last; physical completion still gates the full header/tail,
        // and the allocation cookie is never rewritten.
        let offset = self.native_u64((FAULT_WORDS * 4) as u64);
        let at = self.native_add(address, offset);
        let pointer = spv_result!(self.module, OpConvertUToPtr, physical_pointer, integer_value: IdRef::from(at));
        let marker = self.uconst(if self.stage == Stage::Fragment {
            FAULT_CAPTURE_FRAGMENT_MAGIC
        } else {
            FAULT_CAPTURE_MAGIC
        });
        self.module.store_aligned(pointer, marker, 4);
        self.module.ret();
        self.module.function_end();
    }
}
