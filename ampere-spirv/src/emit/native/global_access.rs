//! Share scalar access/fault control flow while retaining each reached operand.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::{FunctionControl, LoopControl, StorageClass};
use rspirv2::operand::IdRef;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Shape {
    bytes: u32,
    signed: bool,
    store: bool,
    cta: bool,
}

#[derive(Clone, Copy)]
struct Accessor {
    function: u32,
    signature: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct VectorShape {
    words: u32,
    store: bool,
    cta: bool,
}

#[derive(Clone, Copy)]
struct VectorAccessor {
    function: u32,
    signature: u32,
    array: u32,
}

#[derive(Default)]
pub(super) struct Accessors {
    scalar: BTreeMap<Shape, Accessor>,
    vector: BTreeMap<VectorShape, VectorAccessor>,
}

impl Gen {
    /// The caller already resolved this exact component's address and permission.
    /// Failure returns its incoming register bits, preserving partial vector loads.
    pub(super) fn native_outlined_global_component(
        &mut self,
        guest: u32,
        physical: u32,
        data: u8,
        kind: u32,
        store: bool,
        cta_scope: Option<u32>,
        site: u32,
    ) -> bool {
        if self.native.as_ref().unwrap().fault_capture.is_some() {
            // The diagnostic path snapshots architectural state at the elected
            // access. Keep that caller-owned register snapshot in its original arm.
            return false;
        }
        let shape = Shape {
            bytes: match kind {
                0 | 1 => 1,
                2 | 3 => 2,
                _ => 4,
            },
            signed: !store && matches!(kind, 1 | 3),
            store,
            cta: cta_scope.is_some(),
        };
        let accessor = self
            .native
            .as_ref()
            .unwrap()
            .global_accesses
            .scalar
            .get(&shape)
            .copied();
        let accessor = accessor.unwrap_or_else(|| {
            let ty = self.native.as_ref().unwrap().uint64;
            let accessor = Accessor {
                function: self.module.id(),
                signature: self
                    .module
                    .type_function_params(self.uint_ty, &[ty, ty, ty, self.uint_ty, self.uint_ty]),
            };
            self.native
                .as_mut()
                .unwrap()
                .global_accesses
                .scalar
                .insert(shape, accessor);
            accessor
        });
        let fault = self.native_root64(ROOT_FAULT_WORD);
        let site = self.uconst(site);
        let incoming = self.reg(data);
        let value = self.module.call(
            self.uint_ty,
            accessor.function,
            &[guest, physical, fault, site, incoming],
        );
        if !store && data != 255 {
            self.write(Dest::Reg(data), value, Guard::always());
        }
        true
    }

    /// Share one compact `DontUnroll` slow-path loop for cross-page, unaligned,
    /// or faulting `LDG.E.64/128` and `STG.E.64/128` vector accesses.
    pub(super) fn native_outlined_global_vector_slow(
        &mut self,
        address: u32,
        data: u8,
        words: u32,
        store: bool,
        cta_scope: Option<u32>,
        site: u32,
    ) -> bool {
        if self.native.as_ref().unwrap().fault_capture.is_some() {
            return false;
        }
        let shape = VectorShape {
            words,
            store,
            cta: cta_scope.is_some(),
        };
        let accessor = self
            .native
            .as_ref()
            .unwrap()
            .global_accesses
            .vector
            .get(&shape)
            .copied();
        let accessor = accessor.unwrap_or_else(|| {
            let ty = self.native.as_ref().unwrap().uint64;
            let count = self.uconst(words);
            let array = self.module.type_array(self.uint_ty, count);
            let ret = if store { self.void_ty } else { array };
            let accessor = VectorAccessor {
                function: self.module.id(),
                signature: self.module.type_function_params(
                    ret,
                    &[ty, self.uint_ty, ty, ty, self.uint_ty, array],
                ),
                array,
            };
            self.native
                .as_mut()
                .unwrap()
                .global_accesses
                .vector
                .insert(shape, accessor);
            accessor
        });
        let l1_bda = self.native_root64(ROOT_MEMORY_WORD);
        let l1_count = self.native_root32(1);
        let fault = self.native_root64(ROOT_FAULT_WORD);
        let site = self.uconst(site);
        let lanes: Vec<_> = (0..words)
            .map(|component| {
                if data == 255 {
                    self.zero
                } else {
                    self.reg(data + component as u8)
                }
            })
            .collect();
        let values = self.module.construct(accessor.array, &lanes);
        let ret = if store { self.void_ty } else { accessor.array };
        let result = self.module.call(
            ret,
            accessor.function,
            &[l1_bda, l1_count, fault, address, site, values],
        );
        if !store && data != 255 {
            for component in 0..words {
                let word = self.module.extract(self.uint_ty, result, component);
                self.write(Dest::Reg(data + component as u8), word, Guard::always());
            }
        }
        true
    }

    pub(in crate::emit) fn native_global_accesses_emit(&mut self) {
        let Some(native) = self.native.as_ref() else {
            return;
        };
        let accessors: Vec<_> = native
            .global_accesses
            .scalar
            .iter()
            .map(|(&shape, &accessor)| (shape, accessor))
            .collect();
        let vector_accessors: Vec<_> = native
            .global_accesses
            .vector
            .iter()
            .map(|(&shape, &accessor)| (shape, accessor))
            .collect();
        for (shape, accessor) in accessors {
            self.native_global_accessor_emit(shape, accessor);
        }
        for (shape, accessor) in vector_accessors {
            self.native_global_vector_accessor_emit(shape, accessor);
        }
    }

    fn native_global_vector_accessor_emit(&mut self, shape: VectorShape, accessor: VectorAccessor) {
        let ty = self.native.as_ref().unwrap().uint64;
        let ret = if shape.store {
            self.void_ty
        } else {
            accessor.array
        };
        let array_ptr = self
            .module
            .type_pointer(StorageClass::Function, accessor.array);
        self.module.function_control(
            accessor.function,
            ret,
            accessor.signature,
            FunctionControl::DontInline,
        );
        let l1_bda = self.module.parameter(ty);
        let l1_count = self.module.parameter(self.uint_ty);
        let fault_address = self.module.parameter(ty);
        let address = self.module.parameter(ty);
        let site = self.module.parameter(self.uint_ty);
        let incoming = self.module.parameter(accessor.array);
        self.module.label();
        let values = self.module.fn_var(array_ptr);
        let cursor = self.module.fn_var(self.fn_uint);
        self.module.store(values, incoming);
        self.module.store(cursor, self.zero);

        let count = self.uconst(shape.words);
        let four = self.uconst(4);
        let access = self.uconst(if shape.store {
            ACCESS_WRITE
        } else {
            ACCESS_READ
        });
        let zero64 = self.native_u64(0);
        let mask3 = self.native_u64(3);
        let shift2 = self.native_u64(2);
        let ptr32 = self.native.as_ref().unwrap().ptr32;
        let page_table_fn = self
            .native
            .as_ref()
            .unwrap()
            .page_table_lookup
            .map(|lookup| lookup.function);
        let scope = shape.cta.then(|| self.uconst(2));

        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let index = self.module.load(self.uint_ty, cursor);
        let more = spv_binary!(self.module, OpULessThan, self.bool_ty, index, count);
        let mut loop_control = LoopControl::default();
        loop_control.set_dont_unroll(true);
        self.module.emit(rspirv2::core::inst::OpLoopMerge {
            merge_block: IdRef::from(done),
            continue_target: IdRef::from(next),
            loop_control,
        });
        self.module.branch_cond(more, body, done);

        self.module.label_id(body);
        let wide_idx = self.native_widen(index);
        let byte_off = spv_shift!(self.module, OpShiftLeftLogical, ty, wide_idx, shift2);
        let guest = self.native_add(address, byte_off);
        let physical = if let Some(function) = page_table_fn {
            self.module
                .call(ty, function, &[l1_bda, l1_count, guest, four, access])
        } else {
            self.native_page_table_lookup(l1_bda, l1_count, guest, four, access)
        };
        let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero64);
        let alignment = spv_binary!(self.module, OpBitwiseAnd, ty, physical, mask3);
        let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero64);
        let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned);
        let access_ok = self.module.id();
        let failed = self.module.id();
        let checked = self.module.id();
        self.module.selection_merge(checked);
        self.module.branch_cond(valid, access_ok, failed);

        self.module.label_id(failed);
        self.native_fault_report(fault_address, guest, four, access, site);
        self.module.branch(checked);

        self.module.label_id(access_ok);
        let slot = self.module.access_chain(self.fn_uint, values, &[index]);
        let pointer =
            spv_result!(self.module, OpConvertUToPtr, ptr32, integer_value: IdRef::from(physical));
        if shape.store {
            let word = self.module.load(self.uint_ty, slot);
            self.native_global_store(pointer, word, 4, scope);
        } else {
            let word = self.native_global_load(self.uint_ty, pointer, 4, scope);
            self.module.store(slot, word);
        }
        self.module.branch(checked);

        self.module.label_id(checked);
        self.module.branch(next);

        self.module.label_id(next);
        let next_idx = spv_binary!(self.module, OpIAdd, self.uint_ty, index, self.one);
        self.module.store(cursor, next_idx);
        self.module.branch(head);

        self.module.label_id(done);
        if shape.store {
            self.module.ret();
        } else {
            let result = self.module.load(accessor.array, values);
            self.module.emit(OpReturnValue {
                value: IdRef::from(result),
            });
        }
        self.module.function_end();
    }

    fn native_global_accessor_emit(&mut self, shape: Shape, accessor: Accessor) {
        let ty = self.native.as_ref().unwrap().uint64;
        self.module.function_control(
            accessor.function,
            self.uint_ty,
            accessor.signature,
            FunctionControl::DontInline,
        );
        let guest = self.module.parameter(ty);
        let physical = self.module.parameter(ty);
        let fault_address = self.module.parameter(ty);
        let site = self.module.parameter(self.uint_ty);
        let incoming = self.module.parameter(self.uint_ty);
        self.module.label();
        let zero = self.native_u64(0);
        let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero);
        let valid = if shape.bytes == 1 {
            resident
        } else {
            let mask = self.native_u64(u64::from(shape.bytes - 1));
            let alignment = spv_binary!(self.module, OpBitwiseAnd, ty, physical, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero);
            spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned)
        };
        let body = self.module.id();
        let failed = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, failed);
        self.module.label_id(failed);
        let bytes = self.uconst(shape.bytes);
        let access = self.uconst(if shape.store {
            ACCESS_WRITE
        } else {
            ACCESS_READ
        });
        self.native_fault_report(fault_address, guest, bytes, access, site);
        self.module.branch(done);
        self.module.label_id(body);
        let native = self.native.as_ref().unwrap();
        let (scalar, pointer) = match shape.bytes {
            1 => (native.uint8, native.ptr8),
            2 => (native.uint16, native.ptr16),
            _ => (self.uint_ty, native.ptr32),
        };
        let pointer = spv_result!(self.module, OpConvertUToPtr, pointer, integer_value: IdRef::from(physical));
        let scope = shape.cta.then(|| self.uconst(2));
        let value = if shape.store {
            let value = if shape.bytes < 4 {
                spv_result!(self.module, OpUConvert, scalar, unsigned_value: IdRef::from(incoming))
            } else {
                incoming
            };
            self.native_global_store(pointer, value, shape.bytes, scope);
            incoming
        } else {
            let value = self.native_global_load(scalar, pointer, shape.bytes, scope);
            let value = if shape.bytes < 4 {
                spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(value))
            } else {
                value
            };
            if shape.signed {
                self.sign_extend(value, shape.bytes as u8)
            } else {
                value
            }
        };
        self.module.branch(done);
        self.module.label_id(done);
        // Sign extension belongs only to the successful read. A failed byte or
        // halfword load must not reinterpret the previous 32-bit register value.
        let value = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(value), IdRef::from(body)), (IdRef::from(incoming), IdRef::from(failed))].into_iter().collect());
        self.module.emit(OpReturnValue {
            value: IdRef::from(value),
        });
        self.module.function_end();
    }
}
