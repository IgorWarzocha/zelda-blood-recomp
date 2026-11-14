//! First-fault election, immutable verdict fields and optional elected operands.
use super::*;

impl Gen {
    /// Keep a physical failure attached to this command's completion verdict.
    /// First-address fields are written only by the invocation winning count0.
    pub(in crate::emit) fn native_fault(&mut self, guest: u32, bytes: u32, access: u32, site: u32) {
        let access = self.uconst(access);
        self.native_fault_access(guest, bytes, access, site);
    }

    /// `access` is an emitted uint value. Bytes and site remain literal fields.
    pub(super) fn native_fault_access(&mut self, guest: u32, bytes: u32, access: u32, site: u32) {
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
        let four = self.native_u64(4);
        let count_address = self.native_add(address, four);
        let pointer =
            self.module
                .with_id(120, self.native.as_ref().unwrap().ptr32, &[count_address]);
        let scope = self.uconst(1); // Device
        let semantics = self.uconst(0); // The completion dependency orders the payload.
        let old = self
            .module
            .with_id(234, self.uint_ty, &[pointer, scope, semantics, self.one]);
        let first = self.module.with_id(170, self.bool_ty, &[old, self.zero]);
        let write = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(first, write, merge);
        self.module.label_id(write);
        let ty = self.native.as_ref().unwrap().uint64;
        let shift = self.native_u64(32);
        let high = self.module.with_id(194, ty, &[guest, shift]);
        let low = self.module.with_id(113, self.uint_ty, &[guest]);
        let high = self.module.with_id(113, self.uint_ty, &[high]);
        let site = self.uconst(site);
        let bytes = self.uconst(bytes);
        for (word, value) in [(2, low), (3, high), (4, site), (5, access), (6, bytes)] {
            let offset = self.native_u64(word * 4);
            let at = self.native_add(address, offset);
            let pointer = self
                .module
                .with_id(120, self.native.as_ref().unwrap().ptr32, &[at]);
            self.module.store_aligned(pointer, value, 4);
        }
        self.native_capture_fault(address);
        self.module.branch(merge);
        self.module.label_id(merge);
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
                values.push(
                    self.module
                        .with_id(169, self.uint_ty, &[flag, self.one, self.zero]),
                );
            }
        }
        if self.stage == Stage::Fragment {
            let vector = self
                .module
                .load(self.vec4, self.inputs[&Slot::FragCoord(0)]);
            for component in 0..4 {
                let value = self.module.with_id(81, self.float_ty, &[vector, component]);
                values.push(self.module.with_id(124, self.uint_ty, &[value]));
            }
            let front = self
                .module
                .load(self.bool_ty, self.inputs[&Slot::FrontFacing]);
            values.push(
                self.module
                    .with_id(169, self.uint_ty, &[front, self.one, self.zero]),
            );
            values.push(self.zero);
        } else {
            for builtin in [27, 26] {
                let pointer = self.builtins[&builtin];
                let vector = self.module.load(self.vec3u, pointer);
                for component in 0..3 {
                    values.push(self.module.with_id(81, self.uint_ty, &[vector, component]));
                }
            }
        }
        debug_assert_eq!(values.len() + 1, FAULT_CAPTURE_WORDS);
        // Snapshot before the call: the helper cannot reference entry SSA or
        // observe registers after the elected instruction continues.
        let snapshot = self.module.with_id(80, writer.array, &values);
        self.module
            .with_id(57, self.void_ty, &[writer.function, address, snapshot]);
    }
}
