/// SPIR-V 1.4 module assembled in specification order.
pub(crate) struct Module {
    next: u32,
    capabilities: Vec<u32>,
    imports: Vec<u32>,
    entry: Vec<u32>,
    annotations: Vec<u32>,
    types: Vec<u32>,
    code: Vec<u32>,
}

impl Module {
    pub(crate) fn new() -> Self {
        Self {
            next: 1,
            capabilities: Vec::new(),
            imports: Vec::new(),
            entry: Vec::new(),
            annotations: Vec::new(),
            types: Vec::new(),
            code: Vec::new(),
        }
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
        let mut operands = vec![id];
        operands.extend(literal("GLSL.std.450"));
        put(&mut self.imports, 11, &operands);
        id
    }

    pub(crate) fn memory_model(&mut self) {
        put(&mut self.imports, 14, &[0, 1]);
    }

    pub(crate) fn entry(&mut self, model: u32, function: u32, interface: &[u32]) {
        let mut operands = vec![model, function];
        operands.extend(literal("main"));
        operands.extend_from_slice(interface);
        put(&mut self.entry, 15, &operands);
    }

    pub(crate) fn decorate(&mut self, target: u32, decoration: u32, extra: &[u32]) {
        let mut operands = vec![target, decoration];
        operands.extend_from_slice(extra);
        put(&mut self.annotations, 71, &operands);
    }

    pub(crate) fn member_decorate(
        &mut self,
        structure: u32,
        member: u32,
        decoration: u32,
        value: u32,
    ) {
        put(
            &mut self.annotations,
            72,
            &[structure, member, decoration, value],
        );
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

    pub(crate) fn type_vector(&mut self, element: u32, count: u32) -> u32 {
        self.ty(23, &[element, count])
    }

    pub(crate) fn type_pointer(&mut self, storage: u32, ty: u32) -> u32 {
        self.ty(32, &[storage, ty])
    }

    pub(crate) fn type_struct(&mut self, members: &[u32]) -> u32 {
        self.ty(30, members)
    }

    pub(crate) fn type_function(&mut self, result: u32) -> u32 {
        self.ty(33, &[result])
    }

    pub(crate) fn constant(&mut self, ty: u32, bits: u32) -> u32 {
        let id = self.id();
        put(&mut self.types, 43, &[ty, id, bits]);
        id
    }

    pub(crate) fn variable(&mut self, pointer: u32, storage: u32) -> u32 {
        let id = self.id();
        put(&mut self.types, 59, &[pointer, id, storage]);
        id
    }

    pub(crate) fn function(&mut self, id: u32, result: u32, ty: u32) {
        put(&mut self.code, 54, &[result, id, 0, ty]);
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

    pub(crate) fn store(&mut self, pointer: u32, value: u32) {
        put(&mut self.code, 62, &[pointer, value]);
    }

    pub(crate) fn access_chain(&mut self, ty: u32, base: u32, indexes: &[u32]) -> u32 {
        let id = self.id();
        let mut operands = vec![ty, id, base];
        operands.extend_from_slice(indexes);
        put(&mut self.code, 65, &operands);
        id
    }

    pub(crate) fn fmul(&mut self, ty: u32, left: u32, right: u32) -> u32 {
        let id = self.id();
        put(&mut self.code, 133, &[ty, id, left, right]);
        id
    }

    pub(crate) fn fneg(&mut self, ty: u32, value: u32) -> u32 {
        let id = self.id();
        put(&mut self.code, 127, &[ty, id, value]);
        id
    }

    pub(crate) fn ext(&mut self, ty: u32, set: u32, operation: u32, args: &[u32]) -> u32 {
        let id = self.id();
        let mut operands = vec![ty, id, set, operation];
        operands.extend_from_slice(args);
        put(&mut self.code, 12, &operands);
        id
    }

    pub(crate) fn code(&mut self, opcode: u32, operands: &[u32]) {
        put(&mut self.code, opcode, operands);
    }

    pub(crate) fn with_id(&mut self, opcode: u32, ty: u32, rest: &[u32]) -> u32 {
        let id = self.id();
        let mut operands = vec![ty, id];
        operands.extend_from_slice(rest);
        put(&mut self.code, opcode, &operands);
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
        let mut operands = vec![selector, default];
        for (value, label) in cases {
            operands.push(*value);
            operands.push(*label);
        }
        put(&mut self.code, 251, &operands);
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

    pub(crate) fn type_vector_n(&mut self, element: u32, count: u32) -> u32 {
        self.type_vector(element, count)
    }

    pub(crate) fn type_image(&mut self, sampled_ty: u32, dim: u32) -> u32 {
        self.ty(25, &[sampled_ty, dim, 0, 0, 0, 1, 0])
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
        let mut operands = vec![function, mode];
        operands.extend_from_slice(extra);
        put(&mut self.entry, 16, &operands);
    }

    pub(crate) fn function_end(&mut self) {
        put(&mut self.code, 56, &[]);
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        let mut words = vec![0x0723_0203, 0x0001_0400, 0, self.next, 0];
        for section in [
            self.capabilities,
            self.imports,
            self.entry,
            self.annotations,
            self.types,
            self.code,
        ] {
            words.extend(section);
        }
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    fn ty(&mut self, opcode: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        let mut all = vec![id];
        all.extend_from_slice(operands);
        put(&mut self.types, opcode, &all);
        id
    }
}

fn put(buf: &mut Vec<u32>, opcode: u32, operands: &[u32]) {
    buf.push(((1 + operands.len()) as u32) << 16 | opcode);
    buf.extend_from_slice(operands);
}

fn literal(text: &str) -> Vec<u32> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes.resize(bytes.len().div_ceil(4) * 4, 0);
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect()
}
