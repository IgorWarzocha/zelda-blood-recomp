use super::Module;
use super::encode;
use rspirv::spirv;

impl Module {
    pub(crate) fn load(&mut self, ty: u32, pointer: u32) -> u32 {
        self.with_id(spirv::Op::Load as u32, ty, &[pointer])
    }

    pub(crate) fn load_aligned(&mut self, ty: u32, pointer: u32, alignment: u32) -> u32 {
        self.with_id(
            spirv::Op::Load as u32,
            ty,
            &[pointer, spirv::MemoryAccess::ALIGNED.bits(), alignment],
        )
    }

    pub(crate) fn store_aligned(&mut self, pointer: u32, value: u32, alignment: u32) {
        self.code(
            spirv::Op::Store as u32,
            &[
                pointer,
                value,
                spirv::MemoryAccess::ALIGNED.bits(),
                alignment,
            ],
        );
    }

    pub(crate) fn store(&mut self, pointer: u32, value: u32) {
        self.code(spirv::Op::Store as u32, &[pointer, value]);
    }

    /// Workgroup load under the Vulkan memory model: non-private, visible to `scope`.
    pub(crate) fn load_visible(&mut self, ty: u32, pointer: u32, scope: u32) -> u32 {
        let access = (spirv::MemoryAccess::NON_PRIVATE_POINTER
            | spirv::MemoryAccess::MAKE_POINTER_VISIBLE)
            .bits();
        self.with_id(spirv::Op::Load as u32, ty, &[pointer, access, scope])
    }

    /// Workgroup store under the Vulkan memory model: non-private, available to `scope`.
    pub(crate) fn store_available(&mut self, pointer: u32, value: u32, scope: u32) {
        let access = (spirv::MemoryAccess::NON_PRIVATE_POINTER
            | spirv::MemoryAccess::MAKE_POINTER_AVAILABLE)
            .bits();
        self.code(spirv::Op::Store as u32, &[pointer, value, access, scope]);
    }

    pub(crate) fn access_chain(&mut self, ty: u32, base: u32, indexes: &[u32]) -> u32 {
        let mut operands = Vec::with_capacity(1 + indexes.len());
        operands.push(base);
        operands.extend_from_slice(indexes);
        self.with_id(spirv::Op::AccessChain as u32, ty, &operands)
    }

    pub(crate) fn fmul(&mut self, ty: u32, left: u32, right: u32) -> u32 {
        self.with_id(spirv::Op::FMul as u32, ty, &[left, right])
    }

    pub(crate) fn fneg(&mut self, ty: u32, value: u32) -> u32 {
        self.with_id(spirv::Op::FNegate as u32, ty, &[value])
    }

    pub(crate) fn ext(&mut self, ty: u32, set: u32, operation: u32, args: &[u32]) -> u32 {
        if operation == 50
            && self
                .fma_types
                .get(ty)
                .is_some_and(|features| self.fma_features.contains(features))
        {
            if !self.fma_declared {
                self.extension("SPV_KHR_fma");
                self.capability_raw(spirv::Capability::FMAKHR as u32);
                self.fma_declared = true;
            }
            return self.with_id(spirv::Op::FmaKHR as u32, ty, args);
        }
        let id = self.id();
        let head = [ty, id, set, operation];
        self.body(
            spirv::Op::ExtInst as u32,
            encode::instruction(spirv::Op::ExtInst as u32, &head, args),
        );
        if operation == 50 {
            // GLSL Fma needs one consistent precision choice across shaders.
            // NoContraction alone does not guarantee IEEE-fused target results.
            self.decorate(id, spirv::Decoration::NoContraction as u32, &[]);
        }
        id
    }

    pub(crate) fn code(&mut self, opcode: u32, operands: &[u32]) {
        self.body(opcode, encode::instruction(opcode, &[], operands));
    }

    pub(crate) fn with_id(&mut self, opcode: u32, ty: u32, rest: &[u32]) -> u32 {
        let id = self.id();
        let head = [ty, id];
        self.body(opcode, encode::instruction(opcode, &head, rest));
        if matches!(opcode, 129 | 131 | 133 | 136 | 140..=148 | 4427) {
            // Guest floating operations expose each rounding boundary. Keep
            // scalar and vector arithmetic from being fused or reassociated.
            self.decorate(id, spirv::Decoration::NoContraction as u32, &[]);
        }
        id
    }

    pub(crate) fn fn_var(&mut self, pointer: u32) -> u32 {
        let id = self.id();
        let inst = self.variable_inst(pointer, id, spirv::StorageClass::Function as u32);
        self.body(spirv::Op::Variable as u32, inst);
        id
    }

    pub(crate) fn ret(&mut self) {
        self.code(spirv::Op::Return as u32, &[]);
    }

    pub(crate) fn kill(&mut self) {
        self.code(spirv::Op::Kill as u32, &[]);
    }

    pub(crate) fn branch(&mut self, target: u32) {
        self.code(spirv::Op::Branch as u32, &[target]);
    }

    pub(crate) fn branch_cond(&mut self, cond: u32, then: u32, otherwise: u32) {
        self.code(
            spirv::Op::BranchConditional as u32,
            &[cond, then, otherwise],
        );
    }

    pub(crate) fn loop_merge(&mut self, merge: u32, continue_target: u32) {
        self.code(spirv::Op::LoopMerge as u32, &[merge, continue_target, 0]);
    }

    pub(crate) fn selection_merge(&mut self, merge: u32) {
        self.code(spirv::Op::SelectionMerge as u32, &[merge, 0]);
    }

    pub(crate) fn switch(&mut self, selector: u32, default: u32, cases: &[(u32, u32)]) {
        let mut operands = Vec::with_capacity(2 + cases.len() * 2);
        operands.push(selector);
        operands.push(default);
        for &(value, label) in cases {
            operands.push(value);
            operands.push(label);
        }
        self.code(spirv::Op::Switch as u32, &operands);
    }
}
