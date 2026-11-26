mod encode;
mod ops;

use crate::interface::{FmaFeatures, FmaTypes};
use rspirv::binary::Assemble;
use rspirv::dr::{Builder, InsertPoint, Instruction, Operand};
use rspirv::spirv;
use std::collections::{HashMap, HashSet};

/// SPIR-V 1.4 module. rspirv owns instruction layout, ids and binary encoding.
/// Type, constant and decoration deduplication stay here: rspirv rescans every
/// type and does not reuse constants.
pub(crate) struct Module {
    builder: Builder,
    type_ids: HashMap<(u32, Vec<u32>), u32>,
    constant_ids: HashMap<(u32, u64, bool), u32>,
    word_constants: HashMap<u32, (u32, u32)>,
    specialization_ids: HashMap<u32, (u32, u32, u32)>,
    decoration_ids: HashSet<Vec<u32>>,
    fma_features: FmaFeatures,
    fma_types: FmaTypes,
    fma_declared: bool,
}

impl Module {
    pub(crate) fn new() -> Self {
        let mut builder = Builder::new();
        builder.set_version(1, 4);
        // Cache identity uses a zero generator word. rspirv's header default does not.
        builder.module_mut().header.as_mut().unwrap().generator = 0;
        Self {
            builder,
            type_ids: HashMap::new(),
            constant_ids: HashMap::new(),
            word_constants: HashMap::new(),
            specialization_ids: HashMap::new(),
            decoration_ids: HashSet::new(),
            fma_features: FmaFeatures::default(),
            fma_types: FmaTypes::default(),
            fma_declared: false,
        }
    }

    pub(crate) fn enable_fma(&mut self, features: FmaFeatures) {
        self.fma_features = features;
    }

    pub(crate) fn id(&mut self) -> u32 {
        self.builder.id()
    }

    pub(crate) fn capability_shader(&mut self) {
        self.capability_raw(spirv::Capability::Shader as u32);
    }

    pub(crate) fn capability_raw(&mut self, capability: u32) {
        self.builder
            .capability(enumerant(capability, spirv::Capability::from_u32));
    }

    pub(crate) fn import_glsl(&mut self) -> u32 {
        self.builder.ext_inst_import("GLSL.std.450")
    }

    pub(crate) fn memory_model(&mut self) {
        self.builder
            .memory_model(spirv::AddressingModel::Logical, spirv::MemoryModel::GLSL450);
    }

    pub(crate) fn physical_memory_model(&mut self, vulkan: bool) {
        self.capability_raw(spirv::Capability::Int64 as u32);
        self.capability_raw(spirv::Capability::PhysicalStorageBufferAddresses as u32);
        self.extension("SPV_KHR_physical_storage_buffer");
        if vulkan {
            self.extension("SPV_KHR_vulkan_memory_model");
            self.capability_raw(spirv::Capability::VulkanMemoryModel as u32);
            self.capability_raw(spirv::Capability::VulkanMemoryModelDeviceScope as u32);
        }
        self.builder.memory_model(
            spirv::AddressingModel::PhysicalStorageBuffer64,
            if vulkan {
                spirv::MemoryModel::Vulkan
            } else {
                spirv::MemoryModel::GLSL450
            },
        );
    }

    pub(crate) fn extension(&mut self, name: &str) {
        self.builder.extension(name);
    }

    pub(crate) fn entry(&mut self, model: u32, function: u32, interface: &[u32]) {
        self.builder.entry_point(
            enumerant(model, spirv::ExecutionModel::from_u32),
            function,
            "main",
            interface,
        );
    }

    pub(crate) fn decorate(&mut self, target: u32, decoration: u32, extra: &[u32]) {
        let mut operands = Vec::with_capacity(2 + extra.len());
        operands.push(target);
        operands.push(decoration);
        operands.extend_from_slice(extra);
        self.annotation(spirv::Op::Decorate as u32, &operands);
    }

    pub(crate) fn member_decorate(
        &mut self,
        structure: u32,
        member: u32,
        decoration: u32,
        value: u32,
    ) {
        self.annotation(
            spirv::Op::MemberDecorate as u32,
            &[structure, member, decoration, value],
        );
    }

    pub(crate) fn type_void(&mut self) -> u32 {
        self.ty(spirv::Op::TypeVoid as u32, &[])
    }

    pub(crate) fn type_int(&mut self, width: u32, signed: u32) -> u32 {
        self.ty(spirv::Op::TypeInt as u32, &[width, signed])
    }

    pub(crate) fn type_float(&mut self) -> u32 {
        self.ty(spirv::Op::TypeFloat as u32, &[32])
    }

    pub(crate) fn type_half(&mut self) -> u32 {
        self.ty(spirv::Op::TypeFloat as u32, &[16])
    }

    pub(crate) fn type_cooperative_matrix(
        &mut self,
        half: u32,
        scope: u32,
        rows: u32,
        columns: u32,
        use_: u32,
    ) -> u32 {
        self.ty(
            spirv::Op::TypeCooperativeMatrixKHR as u32,
            &[half, scope, rows, columns, use_],
        )
    }

    pub(crate) fn type_vector(&mut self, element: u32, count: u32) -> u32 {
        self.ty(spirv::Op::TypeVector as u32, &[element, count])
    }

    pub(crate) fn type_pointer(&mut self, storage: u32, ty: u32) -> u32 {
        self.ty(spirv::Op::TypePointer as u32, &[storage, ty])
    }

    pub(crate) fn type_struct(&mut self, members: &[u32]) -> u32 {
        self.ty(spirv::Op::TypeStruct as u32, members)
    }

    pub(crate) fn type_readonly_physical_block(&mut self, member: u32) -> u32 {
        // Access decorations distinguish this type from an otherwise identical
        // mutable aggregate. Do not intern it solely by its member types.
        let structure = self.id();
        self.types(encode::instruction(
            spirv::Op::TypeStruct as u32,
            &[structure],
            &[member],
        ));
        self.decorate(structure, spirv::Decoration::Block as u32, &[]);
        self.member_decorate(structure, 0, spirv::Decoration::Offset as u32, 0);
        self.annotation(
            spirv::Op::MemberDecorate as u32,
            &[structure, 0, spirv::Decoration::NonWritable as u32],
        );
        self.type_pointer(spirv::StorageClass::PhysicalStorageBuffer as u32, structure)
    }

    pub(crate) fn type_function(&mut self, result: u32) -> u32 {
        self.type_function_params(result, &[])
    }

    pub(crate) fn type_function_params(&mut self, result: u32, parameters: &[u32]) -> u32 {
        let mut fields = Vec::with_capacity(1 + parameters.len());
        fields.push(result);
        fields.extend_from_slice(parameters);
        self.ty(spirv::Op::TypeFunction as u32, &fields)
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
        let id = self.id();
        let literal = if wide {
            Operand::LiteralBit64(bits)
        } else {
            Operand::LiteralBit32(bits as u32)
        };
        self.types(Instruction::new(
            spirv::Op::Constant,
            Some(ty),
            Some(id),
            vec![literal],
        ));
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
        let id = self.id();
        self.types(Instruction::new(
            spirv::Op::SpecConstant,
            Some(ty),
            Some(id),
            vec![Operand::LiteralBit32(bits)],
        ));
        self.decorate(id, spirv::Decoration::SpecId as u32, &[spec_id]);
        self.specialization_ids.insert(spec_id, (id, ty, bits));
        id
    }

    pub(crate) fn variable(&mut self, pointer: u32, storage: u32) -> u32 {
        let id = self.id();
        let inst = self.variable_inst(pointer, id, storage);
        self.types(inst);
        id
    }

    pub(crate) fn function(&mut self, id: u32, result: u32, ty: u32) {
        self.function_control(id, result, ty, 0);
    }

    pub(crate) fn function_control(&mut self, id: u32, result: u32, ty: u32, control: u32) {
        self.builder.select_block(None).ok();
        self.builder
            .begin_function(
                result,
                Some(id),
                spirv::FunctionControl::from_bits_retain(control),
                ty,
            )
            .expect("SPIR-V function opened inside another function");
    }

    pub(crate) fn label(&mut self) -> u32 {
        let id = self.id();
        self.label_id(id);
        id
    }

    pub(crate) fn label_id(&mut self, id: u32) {
        self.builder.select_block(None).ok();
        self.builder
            .begin_block(Some(id))
            .expect("SPIR-V block opened outside a function");
    }

    pub(crate) fn type_bool(&mut self) -> u32 {
        self.ty(spirv::Op::TypeBool as u32, &[])
    }

    pub(crate) fn type_runtime_array(&mut self, element: u32) -> u32 {
        self.ty(spirv::Op::TypeRuntimeArray as u32, &[element])
    }

    pub(crate) fn type_array(&mut self, element: u32, length: u32) -> u32 {
        self.ty(spirv::Op::TypeArray as u32, &[element, length])
    }

    pub(crate) fn type_image(&mut self, sampled_ty: u32, dim: u32) -> u32 {
        self.ty(
            spirv::Op::TypeImage as u32,
            &[sampled_ty, dim, 0, 0, 0, 1, 0],
        )
    }

    pub(crate) fn native_image_type(
        &mut self,
        scalar: u32,
        dim: u32,
        depth: bool,
        arrayed: bool,
        multisampled: bool,
        storage: bool,
        format: u32,
    ) -> u32 {
        self.ty(
            spirv::Op::TypeImage as u32,
            &[
                scalar,
                dim,
                u32::from(depth),
                u32::from(arrayed),
                u32::from(multisampled),
                if storage { 2 } else { 1 },
                format,
            ],
        )
    }

    pub(crate) fn type_sampler(&mut self) -> u32 {
        self.ty(spirv::Op::TypeSampler as u32, &[])
    }

    pub(crate) fn type_sampled_image(&mut self, image: u32) -> u32 {
        self.ty(spirv::Op::TypeSampledImage as u32, &[image])
    }

    pub(crate) fn const_true(&mut self, ty: u32) -> u32 {
        let id = self.id();
        self.types(Instruction::new(
            spirv::Op::ConstantTrue,
            Some(ty),
            Some(id),
            Vec::new(),
        ));
        id
    }

    pub(crate) fn const_false(&mut self, ty: u32) -> u32 {
        let id = self.id();
        self.types(Instruction::new(
            spirv::Op::ConstantFalse,
            Some(ty),
            Some(id),
            Vec::new(),
        ));
        id
    }

    pub(crate) fn execution_mode(&mut self, function: u32, mode: u32, extra: &[u32]) {
        self.builder.execution_mode(
            function,
            enumerant(mode, spirv::ExecutionMode::from_u32),
            extra,
        );
    }

    pub(crate) fn function_end(&mut self) {
        self.builder.select_block(None).ok();
        self.builder
            .end_function()
            .expect("SPIR-V function end without a function");
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        let mut words = Vec::new();
        self.builder.module().assemble_into(&mut words);
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    fn ty(&mut self, opcode: u32, operands: &[u32]) -> u32 {
        let key = (opcode, operands.to_vec());
        if let Some(&id) = self.type_ids.get(&key) {
            return id;
        }
        let id = self.id();
        self.types(encode::instruction(opcode, &[id], operands));
        self.fma_types.declare(opcode, id, operands);
        self.type_ids.insert(key, id);
        id
    }

    fn annotation(&mut self, opcode: u32, operands: &[u32]) {
        let mut key = Vec::with_capacity(1 + operands.len());
        key.push(opcode);
        key.extend_from_slice(operands);
        if self.decoration_ids.insert(key) {
            self.builder
                .module_mut()
                .annotations
                .push(encode::instruction(opcode, &[], operands));
        }
    }

    fn types(&mut self, inst: Instruction) {
        self.builder.module_mut().types_global_values.push(inst);
    }

    fn variable_inst(&self, pointer: u32, id: u32, storage: u32) -> Instruction {
        Instruction::new(
            spirv::Op::Variable,
            Some(pointer),
            Some(id),
            vec![Operand::StorageClass(enumerant(
                storage,
                spirv::StorageClass::from_u32,
            ))],
        )
    }

    fn body(&mut self, opcode: u32, inst: Instruction) {
        if opcode == spirv::Op::FunctionParameter as u32 {
            let function = self
                .builder
                .selected_function()
                .expect("SPIR-V parameter outside a function");
            self.builder.module_mut().functions[function]
                .parameters
                .push(inst);
            return;
        }
        self.builder
            .insert_into_block(InsertPoint::End, inst)
            .expect("SPIR-V instruction outside a block");
    }
}

fn enumerant<T>(word: u32, convert: fn(u32) -> Option<T>) -> T {
    convert(word).unwrap_or_else(|| panic!("SPIR-V value {word}"))
}
