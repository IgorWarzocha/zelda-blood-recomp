//! Optional operands from the invocation elected by the existing first-fault
//! atomic. Never another dispatch, verdict, resource lookup or completion wait.
use super::*;

impl Gen {
    pub(super) fn native_capture_fault(&mut self, address: u32) {
        let native = self.native.as_ref().unwrap();
        if !native.fault_capture {
            return;
        }
        let instruction = native.instruction;
        let mut values = Vec::with_capacity(FAULT_CAPTURE_WORDS - 1);
        for word in 0..4 {
            values.push(self.uconst(instruction.map_or(0, |raw| raw.word(word))));
        }
        for register in 0..64 {
            values.push(self.reg(register));
        }
        for register in 0..16 {
            values.push(self.native_uniform(register));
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
        for builtin in [27, 26] {
            let pointer = self.builtins[&builtin];
            let vector = self.module.load(self.vec3u, pointer);
            for component in 0..3 {
                values.push(self.module.with_id(81, self.uint_ty, &[vector, component]));
            }
        }
        debug_assert_eq!(values.len() + 1, FAULT_CAPTURE_WORDS);
        // Publish the tail marker last; the immutable physical completion gate
        // still owns visibility and checks the untouched allocation cookie.
        for (word, value) in values
            .into_iter()
            .enumerate()
            .map(|(word, value)| (word + 1, value))
            .chain(std::iter::once((0, self.uconst(FAULT_CAPTURE_MAGIC))))
        {
            let offset = self.native_u64((FAULT_WORDS + word) as u64 * 4);
            let at = self.native_add(address, offset);
            let pointer = self
                .module
                .with_id(120, self.native.as_ref().unwrap().ptr32, &[at]);
            self.module.store_aligned(pointer, value, 4);
        }
    }
}
