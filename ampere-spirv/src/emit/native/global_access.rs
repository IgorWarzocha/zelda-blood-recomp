//! Share scalar access/fault control flow while retaining each reached operand.
use super::*;
use rspirv2::core::inst::OpReturnValue;
use rspirv2::core::operands::{FunctionControl, StorageClass};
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

#[derive(Default)]
pub(super) struct Accessors {
    scalar: BTreeMap<Shape, Accessor>,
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
        let Some(latch) = self.native_fault_latch() else {
            // The diagnostic path snapshots architectural state at the elected
            // access. Keep that caller-owned register snapshot in its original arm.
            return false;
        };
        if self.native.as_ref().unwrap().fault_capture.is_some() {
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
            let fn_u64 = self.module.type_pointer(StorageClass::Function, ty);
            let accessor = Accessor {
                function: self.module.id(),
                signature: self.module.type_function_params(
                    self.uint_ty,
                    &[
                        ty,
                        ty,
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
            self.native
                .as_mut()
                .unwrap()
                .global_accesses
                .scalar
                .insert(shape, accessor);
            accessor
        });
        let site = self.uconst(site);
        let incoming = self.reg(data);
        let value = self.module.call(
            self.uint_ty,
            accessor.function,
            &[
                guest,
                physical,
                site,
                incoming,
                latch.hit,
                latch.guest,
                latch.site,
                latch.access,
                latch.bytes,
            ],
        );
        if !store && data != 255 {
            self.write(Dest::Reg(data), value, Guard::always());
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
        for (shape, accessor) in accessors {
            self.native_global_accessor_emit(shape, accessor);
        }
    }

    fn native_global_accessor_emit(&mut self, shape: Shape, accessor: Accessor) {
        let ty = self.native.as_ref().unwrap().uint64;
        let fn_u64 = self.module.type_pointer(StorageClass::Function, ty);
        self.module.function_control(
            accessor.function,
            self.uint_ty,
            accessor.signature,
            FunctionControl::DontInline,
        );
        let guest = self.module.parameter(ty);
        let physical = self.module.parameter(ty);
        let site = self.module.parameter(self.uint_ty);
        let incoming = self.module.parameter(self.uint_ty);
        let latch = faults::Latch {
            hit: self.module.parameter(self.fn_bool),
            guest: self.module.parameter(fn_u64),
            site: self.module.parameter(self.fn_uint),
            access: self.module.parameter(self.fn_uint),
            bytes: self.module.parameter(self.fn_uint),
        };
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
        self.native_fault_latch_into(latch, guest, bytes, access, site);
        self.module.branch(done);
        self.module.label_id(body);
        let native = self.native.as_ref().unwrap();
        let (scalar, pointer_ty) = match shape.bytes {
            1 => (native.uint8, native.ptr8),
            2 => (native.uint16, native.ptr16),
            _ => (self.uint_ty, native.ptr32),
        };
        let scope = shape.cta.then(|| self.uconst(2));
        let value = if shape.store {
            let pointer = spv_result!(self.module, OpConvertUToPtr, pointer_ty, integer_value: IdRef::from(physical));
            let value = if shape.bytes < 4 {
                spv_result!(self.module, OpUConvert, scalar, unsigned_value: IdRef::from(incoming))
            } else {
                incoming
            };
            self.native_global_store(pointer, value, shape.bytes, scope);
            incoming
        } else {
            let value = self.native_global_read(scalar, pointer_ty, physical, shape.bytes, scope);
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
