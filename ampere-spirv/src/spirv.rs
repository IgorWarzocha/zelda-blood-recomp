use crate::interface::{FmaFeatures, FmaTypes};
use rspirv::binary::Assemble;
use rspirv::dr::{ModuleHeader, Operand};
use std::collections::{HashMap, HashSet};

/// SPIR-V 1.4 module assembled in specification order.
pub(crate) struct Module {
    next: u32,
    capabilities: Vec<u32>,
    extensions: Vec<u32>,
    imports: Vec<u32>,
    entry: Vec<u32>,
    annotations: Vec<u32>,
    types: Vec<u32>,
    code: Vec<u32>,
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
        Self {
            next: 1,
            capabilities: Vec::new(),
            extensions: Vec::new(),
            imports: Vec::new(),
            entry: Vec::new(),
            annotations: Vec::new(),
            types: Vec::new(),
            code: Vec::new(),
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
        let id = self.next;
        self.next += 1;
        id
    }

    pub(crate) fn capability_shader(&mut self) {
        put(&mut self.capabilities, 17, &[1]);
    }

    pub(crate) fn capability_raw(&mut self, capability: u32) {
        put(&mut self.capabilities, 17, &[capability]);
    }

    pub(crate) fn import_glsl(&mut self) -> u32 {
        let id = self.id();
        put_string(&mut self.imports, 11, &[id], "GLSL.std.450", &[]);
        id
    }

    pub(crate) fn memory_model(&mut self) {
        put(&mut self.imports, 14, &[0, 1]);
    }

    pub(crate) fn physical_memory_model(&mut self, vulkan: bool) {
        self.capability_raw(11); // Int64
        self.capability_raw(5347); // PhysicalStorageBufferAddresses
        self.extension("SPV_KHR_physical_storage_buffer");
        if vulkan {
            self.extension("SPV_KHR_vulkan_memory_model");
            self.capability_raw(5345);
            self.capability_raw(5346);
        }
        put(&mut self.imports, 14, &[5348, if vulkan { 3 } else { 1 }]);
    }

    pub(crate) fn extension(&mut self, name: &str) {
        put_string(&mut self.extensions, 10, &[], name, &[]);
    }

    pub(crate) fn entry(&mut self, model: u32, function: u32, interface: &[u32]) {
        put_string(&mut self.entry, 15, &[model, function], "main", interface);
    }

    pub(crate) fn decorate(&mut self, target: u32, decoration: u32, extra: &[u32]) {
        let mut operands = vec![target, decoration];
        operands.extend_from_slice(extra);
        self.annotation(71, &operands);
    }

    pub(crate) fn member_decorate(
        &mut self,
        structure: u32,
        member: u32,
        decoration: u32,
        value: u32,
    ) {
        self.annotation(72, &[structure, member, decoration, value]);
    }

    pub(crate) fn type_void(&mut self) -> u32 {
        self.ty(19, &[])
    }

    pub(crate) fn type_int(&mut self, width: u32, signed: u32) -> u32 {
        self.ty(21, &[width, signed])
    }

    pub(crate) fn type_float(&mut self) -> u32 {
        self.ty(22, &[32])
    }

    pub(crate) fn type_half(&mut self) -> u32 {
        self.ty(22, &[16])
    }

    pub(crate) fn type_cooperative_matrix(
        &mut self,
        half: u32,
        scope: u32,
        rows: u32,
        columns: u32,
        use_: u32,
    ) -> u32 {
        self.ty(4456, &[half, scope, rows, columns, use_])
    }

    pub(crate) fn type_vector(&mut self, element: u32, count: u32) -> u32 {
        self.ty(23, &[element, count])
    }

    pub(crate) fn type_pointer(&mut self, storage: u32, ty: u32) -> u32 {
        self.ty(32, &[storage, ty])
    }

    pub(crate) fn type_struct(&mut self, members: &[u32]) -> u32 {
        self.ty(30, members)
    }

    pub(crate) fn type_readonly_physical_block(&mut self, member: u32) -> u32 {
        // Access decorations distinguish this type from an otherwise identical
        // mutable aggregate. Do not intern it solely by its member types.
        let structure = self.id();
        put(&mut self.types, 30, &[structure, member]);
        self.decorate(structure, 2, &[]); // Block
        self.member_decorate(structure, 0, 35, 0); // Offset
        self.annotation(72, &[structure, 0, 24]); // NonWritable has no operands.
        self.type_pointer(5349, structure)
    }

    pub(crate) fn type_function(&mut self, result: u32) -> u32 {
        self.type_function_params(result, &[])
    }

    pub(crate) fn type_function_params(&mut self, result: u32, parameters: &[u32]) -> u32 {
        let mut fields = vec![result];
        fields.extend_from_slice(parameters);
        self.ty(33, &fields)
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
        let operands = [ty, id, bits as u32, (bits >> 32) as u32];
        put(&mut self.types, 43, &operands[..if wide { 4 } else { 3 }]);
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
        put(&mut self.types, 50, &[ty, id, bits]);
        self.decorate(id, 1, &[spec_id]);
        self.specialization_ids.insert(spec_id, (id, ty, bits));
        id
    }

    pub(crate) fn variable(&mut self, pointer: u32, storage: u32) -> u32 {
        let id = self.id();
        put(&mut self.types, 59, &[pointer, id, storage]);
        id
    }

    pub(crate) fn function(&mut self, id: u32, result: u32, ty: u32) {
        self.function_control(id, result, ty, 0);
    }

    pub(crate) fn function_control(&mut self, id: u32, result: u32, ty: u32, control: u32) {
        put(&mut self.code, 54, &[result, id, control, ty]);
    }

    pub(crate) fn label(&mut self) -> u32 {
        let id = self.id();
        self.label_id(id);
        id
    }

    pub(crate) fn label_id(&mut self, id: u32) {
        put(&mut self.code, 248, &[id]);
    }

    pub(crate) fn load(&mut self, ty: u32, pointer: u32) -> u32 {
        let id = self.id();
        put(&mut self.code, 61, &[ty, id, pointer]);
        id
    }

    pub(crate) fn load_aligned(&mut self, ty: u32, pointer: u32, alignment: u32) -> u32 {
        self.with_id(61, ty, &[pointer, 2, alignment])
    }

    pub(crate) fn store_aligned(&mut self, pointer: u32, value: u32, alignment: u32) {
        put(&mut self.code, 62, &[pointer, value, 2, alignment]);
    }

    pub(crate) fn store(&mut self, pointer: u32, value: u32) {
        put(&mut self.code, 62, &[pointer, value]);
    }

    /// Workgroup load under the Vulkan memory model: non-private, visible to `scope`.
    pub(crate) fn load_visible(&mut self, ty: u32, pointer: u32, scope: u32) -> u32 {
        self.with_id(61, ty, &[pointer, 0x30, scope])
    }

    /// Workgroup store under the Vulkan memory model: non-private, available to `scope`.
    pub(crate) fn store_available(&mut self, pointer: u32, value: u32, scope: u32) {
        put(&mut self.code, 62, &[pointer, value, 0x28, scope]);
    }

    pub(crate) fn access_chain(&mut self, ty: u32, base: u32, indexes: &[u32]) -> u32 {
        let id = self.id();
        put_parts(&mut self.code, 65, &[ty, id, base], indexes);
        id
    }

    pub(crate) fn fmul(&mut self, ty: u32, left: u32, right: u32) -> u32 {
        self.with_id(133, ty, &[left, right])
    }

    pub(crate) fn fneg(&mut self, ty: u32, value: u32) -> u32 {
        let id = self.id();
        put(&mut self.code, 127, &[ty, id, value]);
        id
    }

    pub(crate) fn ext(&mut self, ty: u32, set: u32, operation: u32, args: &[u32]) -> u32 {
        if operation == 50
            && self
                .fma_types
                .get(ty)
                .is_some_and(|f| self.fma_features.contains(f))
        {
            if !self.fma_declared {
                self.extension("SPV_KHR_fma");
                self.capability_raw(6030); // FMAKHR
                self.fma_declared = true;
            }
            return self.with_id(4427, ty, args); // OpFmaKHR, same guest operands/modifiers
        }
        let id = self.id();
        put_parts(&mut self.code, 12, &[ty, id, set, operation], args);
        if operation == 50 {
            // GLSL Fma needs one consistent precision choice across shaders.
            // NoContraction alone does not guarantee IEEE-fused target results.
            self.decorate(id, 42, &[]);
        }
        id
    }

    pub(crate) fn code(&mut self, opcode: u32, operands: &[u32]) {
        put(&mut self.code, opcode, operands);
    }

    pub(crate) fn with_id(&mut self, opcode: u32, ty: u32, rest: &[u32]) -> u32 {
        let id = self.id();
        put_parts(&mut self.code, opcode, &[ty, id], rest);
        if matches!(opcode, 129 | 131 | 133 | 136 | 140..=148 | 4427) {
            // Guest floating operations expose each rounding boundary. Keep
            // scalar and vector arithmetic from being fused or reassociated.
            self.decorate(id, 42, &[]); // NoContraction
        }
        id
    }

    pub(crate) fn fn_var(&mut self, pointer: u32) -> u32 {
        let id = self.id();
        put(&mut self.code, 59, &[pointer, id, 7]);
        id
    }

    pub(crate) fn ret(&mut self) {
        put(&mut self.code, 253, &[]);
    }

    pub(crate) fn kill(&mut self) {
        put(&mut self.code, 252, &[]);
    }

    pub(crate) fn branch(&mut self, target: u32) {
        put(&mut self.code, 249, &[target]);
    }

    pub(crate) fn branch_cond(&mut self, cond: u32, then: u32, otherwise: u32) {
        put(&mut self.code, 250, &[cond, then, otherwise]);
    }

    pub(crate) fn loop_merge(&mut self, merge: u32, continue_target: u32) {
        put(&mut self.code, 246, &[merge, continue_target, 0]);
    }

    pub(crate) fn selection_merge(&mut self, merge: u32) {
        put(&mut self.code, 247, &[merge, 0]);
    }

    pub(crate) fn switch(&mut self, selector: u32, default: u32, cases: &[(u32, u32)]) {
        self.code.push(instruction_word(251, 2 + 2 * cases.len()));
        self.code.extend([selector, default]);
        for &(value, label) in cases {
            self.code.extend([value, label]);
        }
    }

    pub(crate) fn type_bool(&mut self) -> u32 {
        self.ty(20, &[])
    }

    pub(crate) fn type_runtime_array(&mut self, element: u32) -> u32 {
        self.ty(29, &[element])
    }

    pub(crate) fn type_array(&mut self, element: u32, length: u32) -> u32 {
        self.ty(28, &[element, length])
    }

    pub(crate) fn type_image(&mut self, sampled_ty: u32, dim: u32) -> u32 {
        self.ty(25, &[sampled_ty, dim, 0, 0, 0, 1, 0])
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
            25,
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
        self.ty(26, &[])
    }

    pub(crate) fn type_sampled_image(&mut self, image: u32) -> u32 {
        self.ty(27, &[image])
    }

    pub(crate) fn const_true(&mut self, ty: u32) -> u32 {
        let id = self.id();
        put(&mut self.types, 41, &[ty, id]);
        id
    }

    pub(crate) fn const_false(&mut self, ty: u32) -> u32 {
        let id = self.id();
        put(&mut self.types, 42, &[ty, id]);
        id
    }

    pub(crate) fn execution_mode(&mut self, function: u32, mode: u32, extra: &[u32]) {
        put_parts(&mut self.entry, 16, &[function, mode], extra);
    }

    pub(crate) fn function_end(&mut self) {
        put(&mut self.code, 56, &[]);
    }

    pub(crate) fn finish(self) -> Vec<u32> {
        let sections = [
            self.capabilities,
            self.extensions,
            self.imports,
            self.entry,
            self.annotations,
            self.types,
            self.code,
        ];
        let mut words = Vec::with_capacity(5 + sections.iter().map(Vec::len).sum::<usize>());
        let mut header = ModuleHeader::new(self.next);
        header.set_version(1, 4);
        header.generator = 0;
        header.assemble_into(&mut words);
        for section in sections {
            words.extend(section);
        }
        words
    }

    fn ty(&mut self, opcode: u32, operands: &[u32]) -> u32 {
        let key = (opcode, operands.to_vec());
        if let Some(&id) = self.type_ids.get(&key) {
            return id;
        }
        let id = self.id();
        put_parts(&mut self.types, opcode, &[id], operands);
        self.fma_types.declare(opcode, id, operands);
        self.type_ids.insert(key, id);
        id
    }

    fn annotation(&mut self, opcode: u32, operands: &[u32]) {
        let mut key = vec![opcode];
        key.extend_from_slice(operands);
        if self.decoration_ids.insert(key) {
            put(&mut self.annotations, opcode, operands);
        }
    }
}

fn instruction_word(opcode: u32, operand_words: usize) -> u32 {
    ((1 + operand_words) as u32) << 16 | opcode
}

fn put(buf: &mut Vec<u32>, opcode: u32, operands: &[u32]) {
    put_parts(buf, opcode, operands, &[]);
}

fn put_parts(buf: &mut Vec<u32>, opcode: u32, head: &[u32], tail: &[u32]) {
    buf.push(instruction_word(opcode, head.len() + tail.len()));
    buf.extend_from_slice(head);
    buf.extend_from_slice(tail);
}

fn put_string(buf: &mut Vec<u32>, opcode: u32, head: &[u32], text: &str, tail: &[u32]) {
    let start = buf.len();
    buf.push(0);
    buf.extend_from_slice(head);
    Operand::from(text).assemble_into(buf);
    buf.extend_from_slice(tail);
    buf[start] = instruction_word(opcode, buf.len() - start - 1);
}
