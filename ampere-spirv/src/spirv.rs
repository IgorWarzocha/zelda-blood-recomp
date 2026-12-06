use crate::error::Error;
use crate::interface::FmaFeatures;
use crate::interface_reflect::{Reflected, Reflection};
use rspirv2::core::{inst::*, inst_meta::*, operands::*};
use rspirv2::inst::{Inst, MaybeIdResult};
use rspirv2::module::{SpirvHeader, SpirvVersion};
use rspirv2::op_switch::{OpSwitch, OpSwitchResolvedTarget, OpSwitchTarget, OpSwitchTargetLen};
use rspirv2::operand::*;
use rspirv2::vec::RawInstVec;
use std::collections::{HashMap, HashSet};

mod types;

pub(crate) struct Emitted {
    pub words: Vec<u32>,
    pub interface: Reflected,
}

/// Zelda's stable section order and interned declaration IDs. Instructions
/// are encoded into packed sections at the producer; no instruction tree.
#[derive(Default)]
pub(crate) struct Module {
    next: u32,
    capabilities: RawInstVec,
    extensions: RawInstVec,
    imports: RawInstVec,
    entry: RawInstVec,
    annotations: RawInstVec,
    types: RawInstVec,
    code: RawInstVec,
    type_ids: HashMap<(u16, Vec<u32>), u32>,
    constant_ids: HashMap<(u32, u64, bool), u32>,
    word_constants: HashMap<u32, (u32, u32)>,
    specialization_ids: HashMap<u32, (u32, u32, u32)>,
    decoration_ids: HashSet<(u32, Decoration)>,
    member_decoration_ids: HashSet<(u32, u32, Decoration)>,
    fma_features: FmaFeatures,
    reflection: Reflection,
    fma_declared: bool,
    preserve_contraction: Option<bool>,
    no_contraction_candidates: Vec<u32>,
    current_block: u32,
    has_discard: bool,
}

impl Module {
    pub(crate) fn new() -> Self {
        Self {
            next: 1,
            ..Self::default()
        }
    }

    pub(crate) fn enable_fma(&mut self, features: FmaFeatures) {
        self.fma_features = features;
    }

    pub(crate) fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    pub(crate) fn capability_shader(&mut self) {
        self.capability(Capability::Shader);
    }

    pub(crate) fn capability(&mut self, capability: Capability) {
        self.reflection.capability(capability);
        self.capabilities.push_inst(OpCapability { capability });
    }

    pub(crate) fn import_glsl(&mut self) -> u32 {
        let id_result = IdResult(self.id());
        self.imports.push_inst(OpExtInstImport {
            id_result,
            name: LiteralString("GLSL.std.450".into()),
        });
        id_result.0
    }

    pub(crate) fn memory_model(&mut self) {
        self.imports.push_inst(OpMemoryModel {
            addressing_model: AddressingModel::Logical,
            memory_model: MemoryModel::GLSL450,
        });
    }

    pub(crate) fn physical_memory_model(&mut self, vulkan: bool) {
        self.capability(Capability::Int64);
        self.capability(Capability::PhysicalStorageBufferAddresses);
        self.extension("SPV_KHR_physical_storage_buffer");
        if vulkan {
            self.extension("SPV_KHR_vulkan_memory_model");
            self.capability(Capability::VulkanMemoryModel);
            self.capability(Capability::VulkanMemoryModelDeviceScope);
        }
        self.imports.push_inst(OpMemoryModel {
            addressing_model: AddressingModel::PhysicalStorageBuffer64,
            memory_model: if vulkan {
                MemoryModel::Vulkan
            } else {
                MemoryModel::GLSL450
            },
        });
    }

    pub(crate) fn extension(&mut self, name: &str) {
        self.extensions.push_inst(OpExtension {
            name: LiteralString(name.into()),
        });
    }

    pub(crate) fn entry(
        &mut self,
        execution_model: ExecutionModel,
        function: u32,
        interface: &[u32],
    ) {
        // Keep NoContraction on geometry-producing stages for invariant
        // clip-position math; drop it on Fragment/Compute/Task to unlock FMA
        // fusion and algebraic optimization in NIR/ACO.
        let preserve = !matches!(
            execution_model,
            ExecutionModel::Fragment | ExecutionModel::GLCompute | ExecutionModel::TaskEXT
        );
        self.preserve_contraction = Some(preserve);
        if preserve {
            let candidates = std::mem::take(&mut self.no_contraction_candidates);
            for id in candidates {
                self.decorate(id, Decoration::NoContraction);
            }
        } else {
            self.no_contraction_candidates.clear();
        }
        self.entry.push_inst(OpEntryPoint {
            execution_model,
            entry_point: IdRef::from(function),
            name: LiteralString("main".into()),
            interface: refs(interface),
        });
    }

    pub(crate) fn execution_mode(&mut self, function: u32, mode: ExecutionMode) {
        self.reflection.execution_mode(&mode);
        self.entry.push_inst(OpExecutionMode {
            entry_point: IdRef::from(function),
            mode,
        });
    }

    pub(crate) fn decorate(&mut self, target: u32, decoration: Decoration) {
        if self.decoration_ids.insert((target, decoration.clone())) {
            self.reflection.decorate(target, &decoration);
            self.annotations.push_inst(OpDecorate {
                target: IdRef::from(target),
                decoration,
            });
        }
    }

    pub(crate) fn member_decorate(&mut self, structure: u32, member: u32, decoration: Decoration) {
        if self
            .member_decoration_ids
            .insert((structure, member, decoration.clone()))
        {
            self.annotations.push_inst(OpMemberDecorate {
                structure_type: IdRef::from(structure),
                member: LiteralInteger(member),
                decoration,
            });
        }
    }

    pub(crate) fn function(&mut self, id: u32, result: u32, ty: u32) {
        self.function_control(id, result, ty, FunctionControl::None);
    }

    pub(crate) fn function_control(
        &mut self,
        id: u32,
        result: u32,
        ty: u32,
        function_control: FunctionControl,
    ) {
        self.emit(OpFunction {
            id_result_type: IdResultType::from(result),
            id_result: IdResult(id),
            function_control,
            function_type: IdRef::from(ty),
        });
    }

    pub(crate) fn parameter(&mut self, ty: u32) -> u32 {
        spv_result!(*self, OpFunctionParameter, ty)
    }

    pub(crate) fn call(&mut self, ty: u32, function: u32, args: &[u32]) -> u32 {
        spv_result!(*self, OpFunctionCall, ty, function: IdRef::from(function), id_ref: refs(args))
    }

    pub(crate) fn label(&mut self) -> u32 {
        let id = self.id();
        self.label_id(id);
        id
    }

    pub(crate) fn label_id(&mut self, id: u32) {
        self.current_block = id;
        self.emit(OpLabel {
            id_result: IdResult(id),
        });
    }

    #[inline]
    pub(crate) fn current_block(&self) -> u32 {
        self.current_block
    }

    pub(crate) fn load(&mut self, ty: u32, pointer: u32) -> u32 {
        self.load_memory(ty, pointer, None)
    }

    pub(crate) fn load_aligned(&mut self, ty: u32, pointer: u32, alignment: u32) -> u32 {
        self.load_memory(ty, pointer, Some(aligned(alignment)))
    }

    pub(crate) fn load_memory(
        &mut self,
        ty: u32,
        pointer: u32,
        memory_access: Option<MemoryAccess>,
    ) -> u32 {
        spv_result!(*self, OpLoad, ty, pointer: IdRef::from(pointer), memory_access: memory_access)
    }

    pub(crate) fn store_aligned(&mut self, pointer: u32, value: u32, alignment: u32) {
        self.store_memory(pointer, value, Some(aligned(alignment)));
    }

    pub(crate) fn store(&mut self, pointer: u32, value: u32) {
        self.store_memory(pointer, value, None);
    }

    pub(crate) fn store_memory(
        &mut self,
        pointer: u32,
        value: u32,
        memory_access: Option<MemoryAccess>,
    ) {
        self.emit(OpStore {
            pointer: IdRef::from(pointer),
            object: IdRef::from(value),
            memory_access,
        });
    }

    /// Workgroup load under the Vulkan memory model: non-private, visible to `scope`.
    pub(crate) fn load_visible(&mut self, ty: u32, pointer: u32, scope: u32) -> u32 {
        let mut access = MemoryAccess::new();
        access.set_non_private_pointer(true);
        access.set_make_pointer_visible(Some(IdScope::from(scope)));
        self.load_memory(ty, pointer, Some(access))
    }

    /// Workgroup store under the Vulkan memory model: non-private, available to `scope`.
    pub(crate) fn store_available(&mut self, pointer: u32, value: u32, scope: u32) {
        let mut access = MemoryAccess::new();
        access.set_non_private_pointer(true);
        access.set_make_pointer_available(Some(IdScope::from(scope)));
        self.store_memory(pointer, value, Some(access));
    }

    pub(crate) fn access_chain(&mut self, ty: u32, base: u32, indexes: &[u32]) -> u32 {
        spv_result!(*self, OpAccessChain, ty, base: IdRef::from(base), indexes: refs(indexes))
    }

    pub(crate) fn construct(&mut self, ty: u32, constituents: &[u32]) -> u32 {
        spv_result!(*self, OpCompositeConstruct, ty, constituents: refs(constituents))
    }

    pub(crate) fn extract(&mut self, ty: u32, composite: u32, index: u32) -> u32 {
        spv_result!(*self, OpCompositeExtract, ty,
            composite: IdRef::from(composite), indexes: std::iter::once(LiteralInteger(index)).collect())
    }

    pub(crate) fn select(&mut self, ty: u32, condition: u32, yes: u32, no: u32) -> u32 {
        spv_result!(*self, OpSelect, ty, condition: IdRef::from(condition), object_1: IdRef::from(yes), object_2: IdRef::from(no))
    }

    pub(crate) fn fmul(&mut self, ty: u32, left: u32, right: u32) -> u32 {
        spv_binary!(*self, OpFMul, ty, left, right)
    }

    pub(crate) fn fneg(&mut self, ty: u32, value: u32) -> u32 {
        spv_unary!(*self, OpFNegate, ty, value)
    }

    pub(crate) fn ext(&mut self, ty: u32, set: u32, operation: u32, args: &[u32]) -> u32 {
        if operation == 50
            && let Some(widths) = self.reflection.fma_width(ty)
            && self.fma_features.contains(widths)
        {
            if !self.fma_declared {
                self.extension("SPV_KHR_fma");
                self.capability(Capability::FMAKHR);
                self.fma_declared = true;
            }
            let [a, b, c] = *args else {
                unreachable!("GLSL Fma takes three arguments")
            };
            let result = spv_result!(*self, OpFmaKHR, ty, operand_1: IdRef::from(a), operand_2: IdRef::from(b), operand_3: IdRef::from(c));
            self.reflection.emitted_fma(widths);
            return result;
        }
        let id = spv_result!(*self, OpExtInst, ty, set: IdRef::from(set), instruction: LiteralInteger(operation), id_ref: refs(args));
        if operation == 50 {
            // GLSL Fma needs a consistent precision choice, not automatic fusion.
            self.decorate(id, Decoration::NoContraction);
        }
        id
    }

    pub(crate) fn emit<I: Inst>(&mut self, instruction: I) -> I::IdResult {
        let id = self.code.push_inst(instruction);
        if [
            OP_F_ADD.opcode,
            OP_F_SUB.opcode,
            OP_F_MUL.opcode,
            OP_F_DIV.opcode,
            OP_F_REM.opcode,
            OP_F_MOD.opcode,
            OP_VECTOR_TIMES_SCALAR.opcode,
            OP_MATRIX_TIMES_SCALAR.opcode,
            OP_VECTOR_TIMES_MATRIX.opcode,
            OP_MATRIX_TIMES_VECTOR.opcode,
            OP_MATRIX_TIMES_MATRIX.opcode,
            OP_OUTER_PRODUCT.opcode,
            OP_DOT.opcode,
        ]
        .contains(&I::META.opcode)
        {
            let result = id.to_optional().unwrap().0;
            match self.preserve_contraction {
                Some(true) => self.decorate(result, Decoration::NoContraction),
                Some(false) => {}
                None => self.no_contraction_candidates.push(result),
            }
        }
        id
    }

    pub(crate) fn fn_var(&mut self, pointer: u32) -> u32 {
        spv_result!(*self, OpVariable, pointer, storage_class: StorageClass::Function, initializer: None)
    }

    pub(crate) fn ret(&mut self) {
        self.emit(OpReturn);
    }
    pub(crate) fn kill(&mut self) {
        self.has_discard = true;
        self.emit(OpKill);
    }

    pub(crate) fn has_discard(&self) -> bool {
        self.has_discard
    }
    pub(crate) fn function_end(&mut self) {
        self.emit(OpFunctionEnd);
    }
    pub(crate) fn branch(&mut self, target: u32) {
        self.emit(OpBranch {
            target_label: IdRef::from(target),
        });
    }

    pub(crate) fn branch_cond(&mut self, cond: u32, then: u32, otherwise: u32) {
        self.emit(OpBranchConditional {
            condition: IdRef::from(cond),
            true_label: IdRef::from(then),
            false_label: IdRef::from(otherwise),
            branch_weights: Default::default(),
        });
    }

    pub(crate) fn loop_merge(&mut self, merge: u32, continue_target: u32) {
        self.emit(OpLoopMerge {
            merge_block: IdRef::from(merge),
            continue_target: IdRef::from(continue_target),
            loop_control: LoopControl::default(),
        });
    }

    pub(crate) fn selection_merge(&mut self, merge: u32) {
        self.emit(OpSelectionMerge {
            merge_block: IdRef::from(merge),
            selection_control: SelectionControl::None,
        });
    }

    /// Only the U32 PC dispatch and source table produce switch selectors.
    pub(crate) fn switch_u32(
        &mut self,
        selector: u32,
        default: u32,
        cases: Vec<(LiteralConst, IdRef)>,
    ) -> Result<(), Error> {
        // SPIR-V's instruction word count is u16. Reject an oversized guest
        // dispatcher rather than panicking inside the encoder.
        if cases.len() > (usize::from(u16::MAX) - 3) / 2 {
            return Err(Error::Code);
        }
        let target = OpSwitchResolvedTarget {
            len: OpSwitchTargetLen::One,
            target: cases,
        };
        self.emit(OpSwitch {
            selector: IdRef::from(selector),
            default: IdRef::from(default),
            target: OpSwitchTarget::Resolved(target),
        });
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Emitted, Error> {
        let interface = self.reflection.finish()?;
        let sections = [
            self.capabilities,
            self.extensions,
            self.imports,
            self.entry,
            self.annotations,
            self.types,
            self.code,
        ];
        let header = SpirvHeader::new(SpirvVersion::new(1, 4), 0, self.next).to_array();
        let mut words =
            Vec::with_capacity(header.len() + sections.iter().map(|s| s.0.len()).sum::<usize>());
        words.extend(header);
        for section in sections {
            words.extend(section.into_vec());
        }
        Ok(Emitted { words, interface })
    }
}

fn aligned(alignment: u32) -> MemoryAccess {
    let mut access = MemoryAccess::new();
    access.set_aligned(Some(LiteralInteger(alignment)));
    access
}

fn refs(values: &[u32]) -> ZeroOrMore<IdRef> {
    values.iter().copied().map(IdRef::from).collect()
}
