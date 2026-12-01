//! First-fault election, immutable verdict fields and optional elected operands.
use super::*;
use rspirv2::core::{
    inst::OpReturnValue,
    operands::{FunctionControl, StorageClass},
};
use rspirv2::operand::{IdMemorySemantics, IdRef, IdScope};

impl Gen {
    /// Declare function-scope first-fault latch variables at entry (before any
    /// `OpStore`) when `fault_capture` is disabled.
    pub(in crate::emit) fn native_fault_latch_declare(&mut self) {
        let Some(native) = self.native.as_ref() else {
            return;
        };
        if native.fault_capture.is_some() {
            return;
        }
        let ty64 = native.uint64;
        let fn_u64 = self.module.type_pointer(StorageClass::Function, ty64);
        let latch = Latch {
            hit: self.module.fn_var(self.fn_bool),
            guest: self.module.fn_var(fn_u64),
            site: self.module.fn_var(self.fn_uint),
            access: self.module.fn_var(self.fn_uint),
            bytes: self.module.fn_var(self.fn_uint),
        };
        self.native.as_mut().unwrap().fault_report = Some(Reporter {
            function: None,
            latch: Some(latch),
        });
    }

    /// Initialize function-scope first-fault latch variables at function entry.
    pub(in crate::emit) fn native_fault_latch_init(&mut self) {
        let Some(latch) = self.native_fault_latch() else {
            return;
        };
        let zero64 = self.native_u64(0);
        self.module.store(latch.hit, self.false_id);
        self.module.store(latch.guest, zero64);
        self.module.store(latch.site, self.zero);
        self.module.store(latch.access, self.zero);
        self.module.store(latch.bytes, self.zero);
    }

    pub(super) fn native_fault_latch(&self) -> Option<Latch> {
        self.native
            .as_ref()
            .and_then(|n| n.fault_report)
            .and_then(|r| r.latch)
    }

    /// Branchless first-fault latch into function-scope variables. Preserves
    /// the first observed `(guest, site, access, bytes)` with zero atomics,
    /// zero buffer stores, and zero branches inside the shader body.
    pub(super) fn native_fault_latch_into(
        &mut self,
        latch: Latch,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) {
        let ty64 = self.native.as_ref().unwrap().uint64;
        let already = self.module.load(self.bool_ty, latch.hit);
        let old_guest = self.module.load(ty64, latch.guest);
        let old_site = self.module.load(self.uint_ty, latch.site);
        let old_access = self.module.load(self.uint_ty, latch.access);
        let old_bytes = self.module.load(self.uint_ty, latch.bytes);
        let new_guest = self.module.select(ty64, already, old_guest, guest);
        let new_site = self.module.select(self.uint_ty, already, old_site, site);
        let new_access = self.module.select(self.uint_ty, already, old_access, access);
        let new_bytes = self.module.select(self.uint_ty, already, old_bytes, bytes);
        self.module.store(latch.guest, new_guest);
        self.module.store(latch.site, new_site);
        self.module.store(latch.access, new_access);
        self.module.store(latch.bytes, new_bytes);
        self.module.store(latch.hit, self.true_id);
    }

    /// Branchless conditional first-fault latch: records `(guest, site, access,
    /// bytes)` only when `condition && !already`, and sets `hit = already || condition`.
    pub(super) fn native_fault_latch_cond_into(
        &mut self,
        latch: Latch,
        condition: u32,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) {
        let ty64 = self.native.as_ref().unwrap().uint64;
        let already = self.module.load(self.bool_ty, latch.hit);
        let not_already = spv_unary!(self.module, OpLogicalNot, self.bool_ty, already);
        let take = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, condition, not_already);
        let old_guest = self.module.load(ty64, latch.guest);
        let old_site = self.module.load(self.uint_ty, latch.site);
        let old_access = self.module.load(self.uint_ty, latch.access);
        let old_bytes = self.module.load(self.uint_ty, latch.bytes);
        let new_guest = self.module.select(ty64, take, guest, old_guest);
        let new_site = self.module.select(self.uint_ty, take, site, old_site);
        let new_access = self.module.select(self.uint_ty, take, access, old_access);
        let new_bytes = self.module.select(self.uint_ty, take, bytes, old_bytes);
        let next_hit = spv_binary!(self.module, OpLogicalOr, self.bool_ty, already, condition);
        self.module.store(latch.guest, new_guest);
        self.module.store(latch.site, new_site);
        self.module.store(latch.access, new_access);
        self.module.store(latch.bytes, new_bytes);
        self.module.store(latch.hit, next_hit);
    }

    /// Emit the single cold epilogue report if this invocation latched a fault.
    pub(in crate::emit) fn native_fault_flush(&mut self) {
        let Some(latch) = self.native_fault_latch() else {
            return;
        };
        let ty64 = self.native.as_ref().unwrap().uint64;
        let hit = self.module.load(self.bool_ty, latch.hit);
        let report = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(hit, report, done);
        self.module.label_id(report);
        let address = self.native_root64(ROOT_FAULT_WORD);
        let guest = self.module.load(ty64, latch.guest);
        let site = self.module.load(self.uint_ty, latch.site);
        let access = self.module.load(self.uint_ty, latch.access);
        let bytes = self.module.load(self.uint_ty, latch.bytes);
        self.native_fault_report(address, guest, bytes, access, site);
        self.module.branch(done);
        self.module.label_id(done);
    }

    /// Keep a physical failure attached to this command's completion verdict.
    /// First-address fields are written only by the invocation winning count0.
    pub(in crate::emit) fn native_fault(&mut self, guest: u32, bytes: u32, access: u32, site: u32) {
        let access = self.uconst(access);
        self.native_fault_access(guest, bytes, access, site);
    }

    /// Conditional fault report used to avoid nested fault diamonds when
    /// `fault_capture` is disabled.
    pub(super) fn native_fault_cond(
        &mut self,
        condition: u32,
        guest: u32,
        bytes: u32,
        access: u32,
        site: u32,
    ) {
        if let Some(latch) = self.native_fault_latch() {
            let access = self.uconst(access);
            let bytes = self.uconst(bytes);
            let site = self.uconst(site);
            self.native_fault_latch_cond_into(latch, condition, guest, bytes, access, site);
            return;
        }
        let report = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(condition, report, done);
        self.module.label_id(report);
        self.native_fault(guest, bytes, access, site);
        self.module.branch(done);
        self.module.label_id(done);
    }

    /// `access` is an emitted uint value. Bytes and site remain literal fields.
    pub(super) fn native_fault_access(&mut self, guest: u32, bytes: u32, access: u32, site: u32) {
        if let Some(latch) = self.native_fault_latch() {
            let site_val = self.uconst(site);
            let bytes_val = self.uconst(bytes);
            self.native_fault_latch_into(latch, guest, bytes_val, access, site_val);
            // Terminal execute faults (`site == u32::MAX`) immediately return
            // via bare `OpReturn` without passing through `native_return`.
            if site == u32::MAX {
                self.native_fault_flush();
            }
            return;
        }
        let helper_merge = if self.stage == Stage::Fragment
            && self.native.as_ref().unwrap().fault_capture.is_some()
        {
            // Vulkan suppresses helper stores/atomics; their atomic result is
            // undefined and must not participate in first-fault election.
            let helper = self.module.load(self.bool_ty, self.builtins[&23]);
            let write = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(helper, merge, write);
            self.module.label_id(write);
            Some(merge)
        } else {
            None
        };
        let address = self.native_root64(ROOT_FAULT_WORD);
        let site = self.uconst(site);
        let bytes = self.uconst(bytes);
        let first = self.native_fault_report(address, guest, bytes, access, site);
        if self.native.as_ref().unwrap().fault_capture.is_some() {
            let write = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(first, write, merge);
            self.module.label_id(write);
            self.native_capture_fault(address);
            self.module.branch(merge);
            self.module.label_id(merge);
        }
        if let Some(merge) = helper_merge {
            self.module.branch(merge);
            self.module.label_id(merge);
        }
    }

    pub(super) fn native_capture_fault(&mut self, address: u32) {
        let native = self.native.as_ref().unwrap();
        let Some(writer) = native.fault_capture else {
            return;
        };
        let instruction = native.instruction;
        let mut values = Vec::with_capacity(FAULT_CAPTURE_WORDS - 1);
        for word in 0..4 {
            values.push(self.uconst(instruction.map_or(0, |raw| raw.word(word))));
        }
        for register in 0..FAULT_CAPTURE_GPRS {
            values.push(self.reg(register as u8));
        }
        for register in 0..FAULT_CAPTURE_URS {
            values.push(self.native_uniform(register as u32));
        }
        for uniform in [false, true] {
            for predicate in 0..7 {
                let pointer = if uniform {
                    self.upreds[predicate]
                } else {
                    self.preds[predicate]
                };
                let flag = self.module.load(self.bool_ty, pointer);
                values.push(self.module.select(self.uint_ty, flag, self.one, self.zero));
            }
        }
        if self.stage == Stage::Fragment {
            let vector = self
                .module
                .load(self.vec4, self.inputs[&Slot::FragCoord(0)]);
            for component in 0..4 {
                let value = self.module.extract(self.float_ty, vector, component);
                values.push(spv_unary!(self.module, OpBitcast, self.uint_ty, value));
            }
            let front = self
                .module
                .load(self.bool_ty, self.inputs[&Slot::FrontFacing]);
            values.push(self.module.select(self.uint_ty, front, self.one, self.zero));
            values.push(self.zero);
        } else {
            for builtin in [27, 26] {
                let pointer = self.builtins[&builtin];
                let vector = self.module.load(self.vec3u, pointer);
                for component in 0..3 {
                    values.push(self.module.extract(self.uint_ty, vector, component));
                }
            }
        }
        debug_assert_eq!(values.len() + 1, FAULT_CAPTURE_WORDS);
        // Snapshot before the call: the helper cannot reference entry SSA or
        // observe registers after the elected instruction continues.
        let snapshot = self.module.construct(writer.array, &values);
        self.module
            .call(self.void_ty, writer.function, &[address, snapshot]);
    }
}

// Function-scope first-fault latch variables (`!fault_capture` production path).
#[derive(Clone, Copy)]
pub(super) struct Latch {
    pub(super) hit: u32,
    pub(super) guest: u32,
    pub(super) site: u32,
    pub(super) access: u32,
    pub(super) bytes: u32,
}

// One first-fault election and payload writer, shared by every executed access.
#[derive(Clone, Copy)]
pub(super) struct Reporter {
    function: Option<(u32, u32)>,
    latch: Option<Latch>,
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
        let function = if let Some((function, _)) = self
            .native
            .as_ref()
            .unwrap()
            .fault_report
            .and_then(|r| r.function)
        {
            function
        } else {
            let ty = self.native.as_ref().unwrap().uint64;
            let function = self.module.id();
            let signature = self.module.type_function_params(
                self.bool_ty,
                &[ty, ty, self.uint_ty, self.uint_ty, self.uint_ty],
            );
            let slot = &mut self.native.as_mut().unwrap().fault_report;
            let latch = slot.and_then(|r| r.latch);
            *slot = Some(Reporter {
                function: Some((function, signature)),
                latch,
            });
            function
        };
        self.module.call(
            self.bool_ty,
            function,
            &[address, guest, bytes, access, site],
        )
    }

    pub(in crate::emit) fn native_fault_report_emit(&mut self) {
        let Some((function, signature)) = self
            .native
            .as_ref()
            .and_then(|n| n.fault_report)
            .and_then(|r| r.function)
        else {
            return;
        };
        let n = self.native.as_ref().unwrap();
        let (ty, ptr32) = (n.uint64, n.ptr32);
        self.module.function_control(
            function,
            self.bool_ty,
            signature,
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

// One bounded tail-copy loop, not hundreds of physical stores per fault site.
#[derive(Clone, Copy)]
pub(super) struct Writer {
    pub(super) function: u32,
    pub(super) array: u32,
    signature: u32,
}

pub(super) fn declare_capture(module: &mut Module, uint: u32, uint64: u32) -> Writer {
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
