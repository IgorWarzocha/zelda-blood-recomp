//! Preserve structural interning and exact scalar literal identity while
//! emitting declarations through generated SPIR-V instruction types.

use super::*;
use crate::{interface::Scalar, interface_reflect::Type};

trait Declaration: Inst<IdResult = IdResult> {
    fn interface_type(&self) -> Option<Type> {
        None
    }
}

impl Declaration for OpTypeInt {
    fn interface_type(&self) -> Option<Type> {
        let scalar = if self.signedness.0 == 0 {
            Scalar::Uint
        } else {
            Scalar::Sint
        };
        Some(Type::Scalar(scalar, self.width.0))
    }
}

impl Declaration for OpTypeFloat {
    fn interface_type(&self) -> Option<Type> {
        Some(Type::Scalar(Scalar::Float, self.width.0))
    }
}

impl Declaration for OpTypeVector {
    fn interface_type(&self) -> Option<Type> {
        Some(Type::Vector(
            self.component_type.as_u32(),
            self.component_count.0,
        ))
    }
}

macro_rules! element_types {
    ($($op:ident: $element:ident),* $(,)?) => {$(
        impl Declaration for $op {
            fn interface_type(&self) -> Option<Type> {
                Some(Type::Element(self.$element.as_u32()))
            }
        }
    )*};
}

element_types!(
    OpTypePointer: ty,
    OpTypeArray: element_type,
    OpTypeRuntimeArray: element_type,
);

macro_rules! other_types {
    ($($op:ident),* $(,)?) => {$(impl Declaration for $op {})*};
}

other_types!(
    OpTypeVoid,
    OpTypeBool,
    OpTypeCooperativeMatrixKHR,
    OpTypeStruct,
    OpTypeFunction,
    OpTypeImage,
    OpTypeSampler,
    OpTypeSampledImage,
);

impl Module {
    fn ty<I: Declaration>(&mut self, operands: &[u32], make: impl FnOnce(IdResult) -> I) -> u32 {
        let key = (I::META.opcode, operands.to_vec());
        if let Some(&id) = self.type_ids.get(&key) {
            return id;
        }
        let id = self.id();
        let instruction = make(IdResult(id));
        if let Some(ty) = instruction.interface_type() {
            self.reflection.define(id, ty);
        }
        self.types.push_inst(instruction);
        self.type_ids.insert(key, id);
        id
    }

    pub(crate) fn type_void(&mut self) -> u32 {
        self.ty(&[], |id_result| OpTypeVoid { id_result })
    }

    pub(crate) fn type_bool(&mut self) -> u32 {
        self.ty(&[], |id_result| OpTypeBool { id_result })
    }

    pub(crate) fn type_int(&mut self, width: u32, signed: u32) -> u32 {
        self.ty(&[width, signed], |id_result| OpTypeInt {
            id_result,
            width: LiteralInteger(width),
            signedness: LiteralInteger(signed),
        })
    }

    pub(crate) fn type_float(&mut self) -> u32 {
        self.type_float_width(32)
    }

    pub(crate) fn type_half(&mut self) -> u32 {
        self.type_float_width(16)
    }

    fn type_float_width(&mut self, width: u32) -> u32 {
        self.ty(&[width], |id_result| OpTypeFloat {
            id_result,
            width: LiteralInteger(width),
            floating_point_encoding: None,
        })
    }

    pub(crate) fn type_cooperative_matrix(
        &mut self,
        half: u32,
        scope: u32,
        rows: u32,
        columns: u32,
        use_: u32,
    ) -> u32 {
        self.ty(&[half, scope, rows, columns, use_], |id_result| {
            OpTypeCooperativeMatrixKHR {
                id_result,
                component_type: IdRef::from(half),
                scope: IdScope::from(scope),
                rows: IdRef::from(rows),
                columns: IdRef::from(columns),
                usage: IdRef::from(use_),
            }
        })
    }

    pub(crate) fn type_vector(&mut self, element: u32, count: u32) -> u32 {
        self.ty(&[element, count], |id_result| OpTypeVector {
            id_result,
            component_type: IdRef::from(element),
            component_count: LiteralInteger(count),
        })
    }

    pub(crate) fn type_pointer(&mut self, storage: StorageClass, ty: u32) -> u32 {
        self.ty(&[storage as u32, ty], |id_result| OpTypePointer {
            id_result,
            storage_class: storage,
            ty: IdRef::from(ty),
        })
    }

    pub(crate) fn type_struct(&mut self, members: &[u32]) -> u32 {
        self.ty(members, |id_result| OpTypeStruct {
            id_result,
            id_ref: refs(members),
        })
    }

    pub(crate) fn type_readonly_physical_block(&mut self, member: u32) -> u32 {
        // Access decorations distinguish this type from an otherwise identical
        // mutable aggregate. Do not intern it solely by its member types.
        let structure = self.id();
        self.types.push_inst(OpTypeStruct {
            id_result: IdResult(structure),
            id_ref: refs(&[member]),
        });
        self.decorate(structure, Decoration::Block);
        self.member_decorate(structure, 0, Decoration::Offset(LiteralInteger(0)));
        self.member_decorate(structure, 0, Decoration::NonWritable);
        self.type_pointer(StorageClass::PhysicalStorageBuffer, structure)
    }

    pub(crate) fn type_function(&mut self, result: u32) -> u32 {
        self.type_function_params(result, &[])
    }

    pub(crate) fn type_function_params(&mut self, result: u32, parameters: &[u32]) -> u32 {
        let key: Vec<_> = std::iter::once(result)
            .chain(parameters.iter().copied())
            .collect();
        self.ty(&key, |id_result| OpTypeFunction {
            id_result,
            return_type: IdRef::from(result),
            id_ref: refs(parameters),
        })
    }

    pub(crate) fn constant(&mut self, ty: u32, bits: u32) -> u32 {
        self.scalar_constant(ty, u64::from(bits), false)
    }

    pub(crate) fn constant64(&mut self, ty: u32, bits: u64) -> u32 {
        self.scalar_constant(ty, bits, true)
    }

    fn scalar_constant(&mut self, ty: u32, bits: u64, wide: bool) -> u32 {
        let key = (ty, bits, wide);
        if let Some(&id) = self.constant_ids.get(&key) {
            return id;
        }
        self.reflection.check_literal(ty, wide);
        let id = self.id();
        let value = if wide {
            LiteralConst::from(bits)
        } else {
            LiteralConst::from(bits as u32)
        };
        self.types.push_inst(OpConstant {
            id_result_type: IdResultType::from(ty),
            id_result: IdResult(id),
            value,
        });
        self.constant_ids.insert(key, id);
        if !wide {
            self.word_constants.insert(id, (ty, bits as u32));
        }
        id
    }

    /// Exact literal IDs, excluding specialization constants and expressions.
    pub(crate) fn word_literal(&self, ty: u32, id: u32) -> Option<u32> {
        let &(actual, value) = self.word_constants.get(&id)?;
        (actual == ty).then_some(value)
    }

    pub(crate) fn spec_constant(&mut self, ty: u32, bits: u32, spec_id: u32) -> u32 {
        if let Some(&(id, old_ty, old_bits)) = self.specialization_ids.get(&spec_id) {
            assert_eq!((ty, bits), (old_ty, old_bits), "conflicting native SpecId");
            return id;
        }
        self.reflection.check_literal(ty, false);
        let id = self.id();
        self.types.push_inst(OpSpecConstant {
            id_result_type: IdResultType::from(ty),
            id_result: IdResult(id),
            value: LiteralConst::from(bits),
        });
        self.decorate(id, Decoration::SpecId(LiteralInteger(spec_id)));
        self.specialization_ids.insert(spec_id, (id, ty, bits));
        id
    }

    pub(crate) fn variable(&mut self, pointer: u32, storage_class: StorageClass) -> u32 {
        let id_result = IdResult(self.id());
        self.reflection
            .variable(id_result.0, pointer, storage_class);
        self.types
            .push_inst(OpVariable {
                id_result_type: IdResultType::from(pointer),
                id_result,
                storage_class,
                initializer: None,
            })
            .0
    }

    pub(crate) fn type_runtime_array(&mut self, element: u32) -> u32 {
        self.ty(&[element], |id_result| OpTypeRuntimeArray {
            id_result,
            element_type: IdRef::from(element),
        })
    }

    pub(crate) fn type_array(&mut self, element: u32, length: u32) -> u32 {
        self.ty(&[element, length], |id_result| OpTypeArray {
            id_result,
            element_type: IdRef::from(element),
            length: IdRef::from(length),
        })
    }

    pub(crate) fn type_image(&mut self, sampled_ty: u32, dim: Dim) -> u32 {
        self.native_image_type(
            sampled_ty,
            dim,
            false,
            false,
            false,
            false,
            ImageFormat::Unknown,
        )
    }

    pub(crate) fn native_image_type(
        &mut self,
        scalar: u32,
        dim: Dim,
        depth: bool,
        arrayed: bool,
        multisampled: bool,
        storage: bool,
        format: ImageFormat,
    ) -> u32 {
        let depth = u32::from(depth);
        let arrayed = u32::from(arrayed);
        let ms = u32::from(multisampled);
        let sampled = if storage { 2 } else { 1 };
        self.ty(
            &[
                scalar,
                dim as u32,
                depth,
                arrayed,
                ms,
                sampled,
                format as u32,
            ],
            |id_result| OpTypeImage {
                id_result,
                sampled_type: IdRef::from(scalar),
                dim,
                depth: LiteralInteger(depth),
                arrayed: LiteralInteger(arrayed),
                ms: LiteralInteger(ms),
                sampled: LiteralInteger(sampled),
                image_format: format,
                access_qualifier: None,
            },
        )
    }

    pub(crate) fn type_sampler(&mut self) -> u32 {
        self.ty(&[], |id_result| OpTypeSampler { id_result })
    }

    pub(crate) fn type_sampled_image(&mut self, image: u32) -> u32 {
        self.ty(&[image], |id_result| OpTypeSampledImage {
            id_result,
            image_type: IdRef::from(image),
        })
    }

    pub(crate) fn const_true(&mut self, ty: u32) -> u32 {
        let id_result = IdResult(self.id());
        self.types
            .push_inst(OpConstantTrue {
                id_result_type: IdResultType::from(ty),
                id_result,
            })
            .0
    }

    pub(crate) fn const_false(&mut self, ty: u32) -> u32 {
        let id_result = IdResult(self.id());
        self.types
            .push_inst(OpConstantFalse {
                id_result_type: IdResultType::from(ty),
                id_result,
            })
            .0
    }
}
