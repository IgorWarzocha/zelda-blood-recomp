use std::collections::BTreeMap;

use crate::attribute::{self, Slot};
use crate::blocks::{self, Term};
use crate::decode::{Alu, Cmp, Dest, Guard, Inst, Operand, Val};
use crate::error::Error;
use crate::program::{Guest, Stage};
use crate::spirv::Module;
mod flow;
mod native;

struct Gen {
    module: Module,
    glsl: u32,
    uint_ty: u32,
    int_ty: u32,
    float_ty: u32,
    bool_ty: u32,
    vec2: u32,
    vec2u: u32,
    vec3f: u32,
    vec3u: u32,
    vec4: u32,
    vec4u: u32,
    pair_ty: u32,
    void_ty: u32,
    function_ty: u32,
    fn_uint: u32,
    fn_bool: u32,
    sb_uint: u32,
    true_id: u32,
    false_id: u32,
    regs: Vec<u32>,
    preds: Vec<u32>,
    upreds: Vec<u32>,
    urs: Vec<u32>,
    pc: u32,
    uints: BTreeMap<u32, u32>,
    cbuf: u32,
    memory: u32,
    local: u32,
    images: BTreeMap<u8, (u32, u32, u32, u32)>,
    inputs: BTreeMap<Slot, u32>,
    input_types: BTreeMap<Slot, u32>,
    outputs: BTreeMap<Slot, u32>,
    builtins: BTreeMap<u32, u32>,
    position: Option<u32>,
    stage: Stage,
    out_float: u32,
    in_float: u32,
    zero: u32,
    one: u32,
    index0: u32,
    native: Option<native::State>,
}

pub(crate) fn native_module(
    guest: &Guest,
    insts: &[Inst],
    specialization: &crate::interface::Specialization,
) -> Result<(Vec<u8>, crate::interface::ControlFlow), Error> {
    module_inner(guest, insts, Some(specialization))
}

fn module_inner(
    guest: &Guest,
    insts: &[Inst],
    specialization: Option<&crate::interface::Specialization>,
) -> Result<(Vec<u8>, crate::interface::ControlFlow), Error> {
    let mut module = Module::new();
    module.capability_shader();
    module.capability_raw(2);
    module.capability_raw(3);
    module.capability_raw(50);
    module.capability_raw(61);
    module.capability_raw(62);
    module.capability_raw(63);
    module.capability_raw(64);
    module.capability_raw(65);
    module.capability_raw(67);
    let glsl = module.import_glsl();
    if specialization.is_some() {
        module.physical_memory_model(specialization.is_some_and(|s| s.cooperative_matrix));
    } else {
        module.memory_model();
    }
    let function = module.id();
    let mut code = Gen::prepare(&mut module, glsl, guest, insts, specialization)?;
    let forward = flow::plan(insts);
    let dispatch = forward.is_none().then(|| blocks::plan(&guest.words, insts));
    let control_flow = if forward.is_some() {
        crate::interface::ControlFlow::Structured
    } else if dispatch.as_ref().unwrap().instruction_dispatch {
        crate::interface::ControlFlow::InstructionDispatch
    } else {
        crate::interface::ControlFlow::BlockDispatch
    };
    code.open_function(function, guest);
    if let Some((nodes, falls)) = forward {
        code.forward_flow(guest, insts, &nodes)?;
        if falls {
            let address = code.native_u64(insts.len() as u64 * 16);
            code.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
            code.module.ret();
        }
    } else {
        let steps = dispatch.unwrap().steps;
        let mut labels = Vec::with_capacity(steps.len());
        for _ in &steps {
            labels.push(code.module.id());
        }
        let head = code.module.id();
        let dispatch = code.module.id();
        let after = code.module.id();
        let missing = code.module.id();
        let cont = code.module.id();
        let exit = code.module.id();
        code.module.branch(head);
        code.module.label_id(head);
        code.module.loop_merge(exit, cont);
        code.module.branch(dispatch);
        code.module.label_id(dispatch);
        let pc = code.load(code.fn_uint, code.pc);
        let cases: Vec<(u32, u32)> = steps
            .iter()
            .enumerate()
            .map(|(ordinal, step)| (step.index as u32, labels[ordinal]))
            .collect();
        code.module.selection_merge(after);
        code.module.switch(pc, missing, &cases);
        code.module.label_id(missing);
        if code.native.is_some() {
            let shift = code.uconst(4);
            let byte = code.module.with_id(196, code.uint_ty, &[pc, shift]);
            let address = code.native_widen(byte);
            code.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
        }
        code.module.ret();
        for (ordinal, step) in steps.iter().enumerate() {
            code.module.label_id(labels[ordinal]);
            for index in step.index..step.body_end {
                if let Some(native) = &mut code.native {
                    native.site = index as u32 * 16;
                    native.instruction = Some(guest.words[index]);
                }
                code.inst(guest.stage, &insts[index])?;
            }
            code.term(&step.term, exit, after)?;
        }
        code.module.label_id(after);
        code.module.branch(cont);
        code.module.label_id(cont);
        code.module.branch(head);
        code.module.label_id(exit);
        code.native_return();
    }
    code.module.function_end();
    let mut interface = Vec::new();
    interface.extend(code.inputs.values().copied());
    interface.extend(code.builtins.values().copied());
    interface.extend(code.outputs.values().copied());
    if let Some(position) = code.position {
        interface.push(position);
    }
    if let Some(native) = &code.native {
        interface.extend(native.interface());
    } else {
        interface.push(code.cbuf);
        interface.push(code.memory);
        interface.push(code.local);
    }
    interface.extend(code.images.values().map(|(var, ..)| *var));
    let model = match guest.stage {
        Stage::Vertex => 0,
        Stage::TessControl => 1,
        Stage::TessEval => 2,
        Stage::Geometry => 3,
        Stage::Fragment => 4,
        Stage::Compute | Stage::Task | Stage::Mesh => 5,
    };
    let (model, function) = if guest.mesh.is_some() {
        (
            if guest.stage == Stage::Task {
                5364
            } else {
                5365
            },
            code.native_mesh_entry(function)?,
        )
    } else {
        (model, function)
    };
    code.module.entry(model, function, &interface);
    if guest.stage == Stage::Fragment {
        code.module.execution_mode(function, 7, &[]);
        if guest.info.fragment_depth {
            code.module.execution_mode(function, 12, &[]);
        }
    }
    if matches!(guest.stage, Stage::Compute | Stage::Task | Stage::Mesh) {
        code.module.execution_mode(function, 17, &guest.local_size);
    }
    code.native_mesh_modes(function);
    code.native_vertex_modes(function);
    Ok((code.module.finish(), control_flow))
}

impl Gen {
    fn prepare(
        module: &mut Module,
        glsl: u32,
        guest: &Guest,
        insts: &[Inst],
        specialization: Option<&crate::interface::Specialization>,
    ) -> Result<Self, Error> {
        let bool_ty = module.type_bool();
        let uint_ty = module.type_int(32, 0);
        let int_ty = module.type_int(32, 1);
        let float_ty = module.type_float();
        let vec2 = module.type_vector(float_ty, 2);
        let vec3f = module.type_vector(float_ty, 3);
        let vec3u = module.type_vector(uint_ty, 3);
        let vec4 = module.type_vector(float_ty, 4);
        let vec2u = module.type_vector(uint_ty, 2);
        let vec4u = module.type_vector(uint_ty, 4);
        let pair_ty = module.type_struct(&[uint_ty, uint_ty]);
        let void_ty = module.type_void();
        let function_ty = module.type_function(void_ty);
        let fn_uint = module.type_pointer(7, uint_ty);
        let fn_bool = module.type_pointer(7, bool_ty);
        let sb_uint = module.type_pointer(12, uint_ty);
        let in_float = module.type_pointer(1, float_ty);
        let out_float = module.type_pointer(3, float_ty);
        let true_id = module.const_true(bool_ty);
        let false_id = module.const_false(bool_ty);
        let zero = module.constant(uint_ty, 0);
        let one = module.constant(uint_ty, 1);
        let index0 = zero;
        let length = module.constant(uint_ty, 4096);
        let native = specialization
            .map(|spec| native::State::declare(module, guest, insts, spec, uint_ty))
            .transpose()?;
        let (cbuf, memory, local) = if native.is_some() {
            (0, 0, 0)
        } else {
            (
                storage(module, uint_ty, 0),
                storage(module, uint_ty, 1),
                storage(module, uint_ty, 5),
            )
        };
        let mut images = BTreeMap::new();
        for (key, dim, binding) in if native.is_some() {
            Vec::new()
        } else {
            vec![(1u8, 1u32, 2u32), (2, 2, 3), (3, 3, 4)]
        } {
            images.insert(key, image_array(module, float_ty, dim, binding, length));
        }
        let mut inputs = BTreeMap::new();
        let mut outputs = BTreeMap::new();
        let mut builtins = BTreeMap::new();
        if specialization.is_some_and(|spec| spec.fault_capture) {
            for id in [33, 37] {
                declare_builtin(module, &mut builtins, uint_ty, vec3u, bool_ty, id, false);
            }
        }
        let mut position = None;
        for (instruction_index, inst) in insts.iter().enumerate() {
            if specialization.is_some()
                && matches!(
                    guest.stage,
                    Stage::Geometry | Stage::TessControl | Stage::TessEval
                )
                && matches!(inst, Inst::AttrLoad { .. } | Inst::AttrStore { .. })
            {
                continue;
            }
            if specialization.is_some()
                && matches!(inst, Inst::AttrLoad { .. } | Inst::AttrStore { .. })
            {
                let word = guest.words[instruction_index];
                let load = word.opcode() == 0x321;
                if word.bits(76, 1) != 0
                    || word.bits(79, 1) != 0
                    || word.bits(if load { 32 } else { 64 }, 8) != 255
                {
                    return Err(Error::Mode {
                        index: instruction_index,
                        opcode: word.opcode(),
                    });
                }
            }
            match *inst {
                Inst::AttrLoad { address, count, .. } => {
                    for lane in 0..count {
                        declare_slot(
                            module,
                            &mut inputs,
                            &mut outputs,
                            &mut position,
                            in_float,
                            out_float,
                            float_ty,
                            vec2,
                            vec4,
                            uint_ty,
                            bool_ty,
                            address + u32::from(lane) * 4,
                            guest.stage,
                            true,
                            specialization,
                        )?;
                    }
                }
                Inst::Ipa { address, .. } => declare_slot(
                    module,
                    &mut inputs,
                    &mut outputs,
                    &mut position,
                    in_float,
                    out_float,
                    float_ty,
                    vec2,
                    vec4,
                    uint_ty,
                    bool_ty,
                    address,
                    guest.stage,
                    true,
                    specialization,
                )?,
                Inst::AttrStore { address, count, .. } => {
                    for lane in 0..count {
                        declare_slot(
                            module,
                            &mut inputs,
                            &mut outputs,
                            &mut position,
                            in_float,
                            out_float,
                            float_ty,
                            vec2,
                            vec4,
                            uint_ty,
                            bool_ty,
                            address + u32::from(lane) * 4,
                            guest.stage,
                            false,
                            specialization,
                        )?;
                    }
                }
                Inst::Transpose { .. }
                | Inst::Native { .. }
                | Inst::Vote { .. }
                | Inst::Shuffle { .. }
                | Inst::Match { .. }
                | Inst::Alu { op: Alu::Redux, .. } => {
                    declare_builtin(
                        module,
                        &mut builtins,
                        uint_ty,
                        vec3u,
                        bool_ty,
                        0,
                        guest.stage == Stage::Fragment,
                    );
                }
                Inst::Special { id, .. } => {
                    declare_builtin(
                        module,
                        &mut builtins,
                        uint_ty,
                        vec3u,
                        bool_ty,
                        id,
                        guest.stage == Stage::Fragment,
                    );
                }
                _ => {}
            }
        }
        let mut input_types = BTreeMap::new();
        if let Some(spec) = specialization {
            for io in &spec.inputs {
                let slot = Slot::User {
                    location: io.location as u8,
                    component: io.component,
                };
                let ty = match io.scalar {
                    crate::interface::Scalar::Float => float_ty,
                    crate::interface::Scalar::Sint => int_ty,
                    crate::interface::Scalar::Uint => uint_ty,
                };
                input_types.insert(slot, ty);
            }
            for inst in insts {
                if let Inst::Ipa {
                    address,
                    flat,
                    centroid,
                    ..
                } = *inst
                {
                    if let Some(slot) = attribute::slot(address)
                        && let Some(&variable) = inputs.get(&slot)
                    {
                        if flat {
                            module.decorate(variable, 14, &[]);
                        } else if centroid {
                            module.decorate(variable, 16, &[]);
                        }
                    }
                }
            }
        }
        let _ = (vec2, vec3f, int_ty);
        if guest.stage == Stage::Vertex && position.is_none() {
            position = Some(position_var(module, float_ty, vec4));
        }
        Ok(Self {
            module: take_module(module),
            glsl,
            uint_ty,
            int_ty,
            float_ty,
            bool_ty,
            vec2,
            vec2u,
            vec3f,
            vec3u,
            vec4,
            vec4u,
            pair_ty,
            void_ty,
            function_ty,
            fn_uint,
            fn_bool,
            sb_uint,
            true_id,
            false_id,
            regs: Vec::new(),
            preds: Vec::new(),
            upreds: Vec::new(),
            urs: Vec::new(),
            pc: 0,
            uints: BTreeMap::from([(0, zero), (1, one)]),
            cbuf,
            memory,
            local,
            images,
            inputs,
            input_types,
            outputs,
            builtins,
            position,
            out_float,
            in_float,
            zero,
            one,
            index0,
            stage: guest.stage,
            native,
        })
    }
}

fn scale_bits(scale: u32) -> u32 {
    match scale {
        1 => 0x3e00_0000,
        2 => 0x3e80_0000,
        3 => 0x3f00_0000,
        5 => 0x4000_0000,
        6 => 0x4080_0000,
        7 => 0x4100_0000,
        _ => 0x3f80_0000,
    }
}

fn take_module(module: &mut Module) -> Module {
    std::mem::replace(module, Module::new())
}

fn storage(module: &mut Module, uint_ty: u32, binding: u32) -> u32 {
    let array = module.type_runtime_array(uint_ty);
    module.decorate(array, 6, &[4]);
    let block = module.type_struct(&[array]);
    module.decorate(block, 2, &[]);
    module.member_decorate(block, 0, 35, 0);
    let pointer = module.type_pointer(12, block);
    let var = module.variable(pointer, 12);
    module.decorate(var, 34, &[0]);
    module.decorate(var, 33, &[binding]);
    var
}

fn image_array(
    module: &mut Module,
    float_ty: u32,
    dim: u32,
    binding: u32,
    length: u32,
) -> (u32, u32, u32, u32) {
    let image = module.type_image(float_ty, dim);
    let sampled = module.type_sampled_image(image);
    let array = module.type_array(sampled, length);
    let pointer = module.type_pointer(0, array);
    let var = module.variable(pointer, 0);
    module.decorate(var, 34, &[0]);
    module.decorate(var, 33, &[binding]);
    let element = module.type_pointer(0, sampled);
    (var, element, sampled, image)
}

fn position_var(module: &mut Module, _float_ty: u32, vec4: u32) -> u32 {
    let block = module.type_struct(&[vec4]);
    module.decorate(block, 2, &[]);
    module.member_decorate(block, 0, 11, 0);
    let pointer = module.type_pointer(3, block);
    module.variable(pointer, 3)
}

fn declare_slot(
    module: &mut Module,
    inputs: &mut BTreeMap<Slot, u32>,
    outputs: &mut BTreeMap<Slot, u32>,
    position: &mut Option<u32>,
    _in_float: u32,
    out_float: u32,
    float_ty: u32,
    vec2: u32,
    vec4: u32,
    uint_ty: u32,
    bool_ty: u32,
    address: u32,
    stage: Stage,
    load: bool,
    specialization: Option<&crate::interface::Specialization>,
) -> Result<(), Error> {
    let Some(slot) = attribute::slot(address) else {
        if specialization.is_some() {
            return Err(Error::Attribute {
                index: 0,
                address: address as u16,
            });
        }
        return Ok(());
    };
    match (slot, load, stage) {
        (Slot::ShadingRate, false, _) => {
            module.extension("SPV_KHR_fragment_shading_rate");
            module.capability_raw(4422);
            let pointer = module.type_pointer(3, uint_ty);
            let variable = module.variable(pointer, 3);
            module.decorate(variable, 11, &[4432]);
            outputs.insert(slot, variable);
        }
        (Slot::Position(_), true, Stage::Fragment) => {
            builtin_var(module, inputs, "frag", uint_ty, bool_ty, vec2, vec4, 15, 4);
        }
        (Slot::Position(_), false, _) => {
            if position.is_none() {
                *position = Some(position_var(module, float_ty, vec4));
            }
        }
        (
            Slot::User {
                location,
                component,
            },
            true,
            _,
        ) => {
            let fact = specialization.and_then(|spec| {
                spec.inputs
                    .iter()
                    .find(|io| io.location == u32::from(location) && io.component == component)
            });
            let scalar = match fact.map(|f| f.scalar) {
                Some(crate::interface::Scalar::Sint) => module.type_int(32, 1),
                Some(crate::interface::Scalar::Uint) => uint_ty,
                _ => float_ty,
            };
            let pointer = module.type_pointer(1, scalar);
            scalar_io(module, inputs, slot, pointer, 1, location, component);
            if let Some(fact) = fact
                && (fact.flat
                    || (stage == Stage::Fragment && fact.scalar != crate::interface::Scalar::Float))
            {
                module.decorate(inputs[&slot], 14, &[]);
            }
        }
        (
            Slot::User {
                location,
                component,
            },
            false,
            _,
        ) => {
            scalar_io(module, outputs, slot, out_float, 3, location, component);
        }
        (Slot::VertexIndex, true, _) => builtin_var(
            module, inputs, "vertex", uint_ty, bool_ty, vec2, vec4, 42, 1,
        ),
        (Slot::InstanceIndex, true, _) => builtin_var(
            module, inputs, "instance", uint_ty, bool_ty, vec2, vec4, 43, 1,
        ),
        (Slot::FrontFacing, true, _) => {
            builtin_var(module, inputs, "front", uint_ty, bool_ty, vec2, vec4, 17, 0)
        }
        (Slot::PrimitiveId, true, _) => {
            builtin_var(module, inputs, "prim", uint_ty, bool_ty, vec2, vec4, 7, 1)
        }
        (Slot::PointCoord(_), true, _) => {
            builtin_var(module, inputs, "point", uint_ty, bool_ty, vec2, vec4, 16, 2)
        }
        (Slot::FragCoord(_), true, _) => {
            builtin_var(module, inputs, "frag", uint_ty, bool_ty, vec2, vec4, 15, 4)
        }
        _ => {}
    }
    let _ = (uint_ty, bool_ty);
    Ok(())
}

fn scalar_io(
    module: &mut Module,
    map: &mut BTreeMap<Slot, u32>,
    slot: Slot,
    pointer: u32,
    storage: u32,
    location: u8,
    component: u8,
) {
    if map.contains_key(&slot) {
        return;
    }
    let id = module.variable(pointer, storage);
    module.decorate(id, 30, &[u32::from(location)]);
    module.decorate(id, 31, &[u32::from(component)]);
    map.insert(slot, id);
}

fn builtin_var(
    module: &mut Module,
    inputs: &mut BTreeMap<Slot, u32>,
    name: &str,
    uint_ty: u32,
    bool_ty: u32,
    vec2: u32,
    vec4: u32,
    builtin: u32,
    width: u32,
) {
    let key = match name {
        "vertex" => Slot::VertexIndex,
        "instance" => Slot::InstanceIndex,
        "front" => Slot::FrontFacing,
        "prim" => Slot::PrimitiveId,
        "point" => Slot::PointCoord(0),
        _ => Slot::FragCoord(0),
    };
    if inputs.contains_key(&key) {
        return;
    }
    let ty = match width {
        0 => bool_ty,
        1 => uint_ty,
        2 => vec2,
        4 => vec4,
        _ => uint_ty,
    };
    let storage = 1;
    let pointer = module.type_pointer(storage, ty);
    let id = module.variable(pointer, storage);
    module.decorate(id, 11, &[builtin]);
    if name == "prim" {
        module.decorate(id, 14, &[]);
    }
    inputs.insert(key, id);
}

fn declare_builtin(
    module: &mut Module,
    builtins: &mut BTreeMap<u32, u32>,
    uint_ty: u32,
    vec3u: u32,
    bool_ty: u32,
    id: u32,
    fragment: bool,
) {
    let (ty, builtin) = match id {
        132 if fragment => {
            module.extension("SPV_KHR_fragment_shading_rate");
            module.capability_raw(4422);
            (uint_ty, 4444)
        }
        0 | 56 | 57 | 58 | 59 | 60 => (uint_ty, 41),
        19 => (bool_ty, 23),
        32 | 33 | 34 | 35 => (vec3u, 27),
        37 | 38 | 39 => (vec3u, 26),
        _ => return,
    };
    if builtins.contains_key(&builtin) {
        return;
    }
    let pointer = module.type_pointer(1, ty);
    let var = module.variable(pointer, 1);
    module.decorate(var, 11, &[builtin]);
    if fragment && ty == uint_ty {
        module.decorate(var, 14, &[]);
    }
    builtins.insert(builtin, var);
}

impl Gen {
    fn open_function(&mut self, function: u32, guest: &Guest) {
        self.module
            .function(function, self.void_ty, self.function_ty);
        self.module.label();
        self.regs = (0..255).map(|_| self.module.fn_var(self.fn_uint)).collect();
        self.preds = (0..7).map(|_| self.module.fn_var(self.fn_bool)).collect();
        self.upreds = (0..7).map(|_| self.module.fn_var(self.fn_bool)).collect();
        self.urs = (0..64).map(|_| self.module.fn_var(self.fn_uint)).collect();
        self.pc = self.module.fn_var(self.fn_uint);
        if let Some(native) = &mut self.native {
            native.function_variables(&mut self.module, self.uint_ty);
        }
        for reg in self.regs.clone() {
            self.store(reg, self.zero);
        }
        for ur in self.urs.clone() {
            self.store(ur, self.zero);
        }
        for pred in self.preds.clone() {
            self.store(pred, self.false_id);
        }
        for pred in self.upreds.clone() {
            self.store(pred, self.false_id);
        }
        self.store(self.pc, self.zero);
        self.native_open();
        if self.native.is_none()
            && guest.stage == Stage::Vertex
            && let Some(position) = self.position
        {
            for component in 0u32..4 {
                let bits = if component == 3 { 0x3f80_0000 } else { 0 };
                let value = self.fconst(bits);
                self.store_position(position, component, value);
            }
        }
    }

    fn term(&mut self, term: &Term, exit: u32, cont: u32) -> Result<(), Error> {
        match *term {
            Term::Exit { guard, fall } => {
                if guard.is_always() {
                    self.native_return();
                } else {
                    let condition = self.guard(guard);
                    let returned = self.module.id();
                    let merge = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(condition, returned, merge);
                    self.module.label_id(returned);
                    self.native_return();
                    self.module.label_id(merge);
                    self.goto(fall, cont, exit);
                }
            }
            Term::Fall(next) => self.goto(next, cont, exit),
            Term::Jump {
                target,
                fall,
                guard,
            } => {
                if guard.is_always() {
                    self.goto(target, cont, exit);
                } else {
                    let cond = self.guard(guard);
                    let target = self.uconst(target as u32);
                    let fall = self.uconst(fall as u32);
                    let chosen = self
                        .module
                        .with_id(169, self.uint_ty, &[cond, target, fall]);
                    self.store(self.pc, chosen);
                    self.module.branch(cont);
                }
            }
            Term::Indirect {
                reg,
                uniform,
                guard,
                fall,
            } => {
                let raw = if uniform {
                    self.operand(
                        Operand {
                            val: Val::Ur(reg),
                            abs: false,
                            neg: false,
                        },
                        false,
                    )?
                } else {
                    self.reg(reg)
                };
                let shift = self.uconst(4);
                let index = self.module.with_id(194, self.uint_ty, &[raw, shift]);
                let condition = self.guard(guard);
                let fall = self.uconst(fall as u32);
                let index = self
                    .module
                    .with_id(169, self.uint_ty, &[condition, index, fall]);
                self.store(self.pc, index);
                self.module.branch(cont);
            }
            Term::Kill { guard, fall } => {
                if guard.is_always() {
                    self.module.kill();
                } else {
                    let cond = self.guard(guard);
                    let merge = self.module.id();
                    let killed = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(cond, killed, merge);
                    self.module.label_id(killed);
                    self.module.kill();
                    self.module.label_id(merge);
                    self.goto(fall, cont, exit);
                }
            }
        }
        Ok(())
    }

    fn goto(&mut self, next: usize, cont: u32, exit: u32) {
        if next == usize::MAX {
            self.module.branch(exit);
            return;
        }
        let next = self.uconst(next as u32);
        self.store(self.pc, next);
        self.module.branch(cont);
    }

    fn inst(&mut self, stage: Stage, inst: &Inst) -> Result<(), Error> {
        if let Inst::Native { word, guard } = *inst {
            if word.opcode() == 0x3c2 {
                return self.native_instruction(word, guard);
            }
        }
        let mut instruction = *inst;
        let guard = instruction.take_guard();
        if guard.is_always() {
            return self.unconditional_inst(stage, &instruction);
        }
        let condition = self.guard(guard);
        let body = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(condition, body, merge);
        self.module.label_id(body);
        self.unconditional_inst(stage, &instruction)?;
        self.module.branch(merge);
        self.module.label_id(merge);
        Ok(())
    }

    fn unconditional_inst(&mut self, stage: Stage, inst: &Inst) -> Result<(), Error> {
        if self
            .native
            .as_ref()
            .is_some_and(|n| n.vertex_stage.is_some())
            && matches!(inst, Inst::AttrLoad { .. } | Inst::AttrStore { .. })
        {
            return self.native_vertex_attribute();
        }
        match *inst {
            Inst::Native { word, guard } => self.native_instruction(word, guard)?,
            Inst::Nop
            | Inst::Exit { .. }
            | Inst::Kill { .. }
            | Inst::Branch { .. }
            | Inst::Indirect { .. } => {}
            Inst::Barrier => self
                .module
                .code(225, &[0x800 | 0x10 | 0x8 | 0x2, 0x8 | 0x2]),
            Inst::Alu {
                dest,
                op,
                a,
                b,
                c,
                scale,
                sat,
                guard,
            } => {
                let value = self.alu(op, a, b, c, scale, sat)?;
                self.write(dest, value, guard);
            }
            Inst::SetPred {
                dest,
                second,
                uniform,
                floating,
                cmp,
                a,
                b,
                signed,
                combine,
                input,
                guard: _,
            } => {
                let bit = self.compare(floating, signed, cmp, a, b)?;
                let input = self.guard(input);
                for (target, invert) in [(dest, false), (second, true)] {
                    if target == 7 {
                        continue;
                    }
                    let value = if invert {
                        self.module.with_id(168, self.bool_ty, &[bit])
                    } else {
                        bit
                    };
                    let combined = match combine {
                        0 => self.module.with_id(167, self.bool_ty, &[value, input]),
                        1 => self.module.with_id(166, self.bool_ty, &[value, input]),
                        _ => self.module.with_id(164, self.bool_ty, &[value, input]),
                    };
                    let pointer = if uniform {
                        self.upreds[target as usize]
                    } else {
                        self.preds[target as usize]
                    };
                    self.store(pointer, combined);
                }
            }
            Inst::Sel {
                dest,
                floating,
                cond,
                a,
                b,
                guard,
            } => {
                let cond = self.guard(cond);
                let mut left = self.operand(a, floating)?;
                let mut right = self.operand(b, floating)?;
                if floating {
                    left = self.bitcast(self.float_ty, left);
                    right = self.bitcast(self.float_ty, right);
                }
                let ty = if floating {
                    self.float_ty
                } else {
                    self.uint_ty
                };
                let value = self.module.with_id(169, ty, &[cond, left, right]);
                let value = if floating {
                    self.bitcast(self.uint_ty, value)
                } else {
                    value
                };
                self.write(dest, value, guard);
            }
            Inst::Mem {
                store,
                data,
                addr,
                offset,
                bytes,
                signed,
                words,
                guard,
            } => {
                self.memory(store, data, addr, offset, bytes, signed, words, guard)?;
            }
            Inst::Tex {
                dest,
                index,
                index_reg,
                dim,
                regs,
                mask,
                guard,
            } => {
                self.tex(dest, index, index_reg, dim, regs, mask, guard)?;
            }
            Inst::Ipa {
                dest,
                address,
                guard,
                ..
            }
            | Inst::AttrLoad {
                dest,
                address,
                count: 1,
                guard,
            } => {
                let value = self.read_attr(stage, address, true)?;
                self.write(Dest::Reg(dest), value, guard);
            }
            Inst::AttrLoad {
                dest,
                address,
                count,
                guard,
            } => {
                for lane in 0..count {
                    let value = self.read_attr(stage, address + u32::from(lane) * 4, true)?;
                    self.write(Dest::Reg(dest.wrapping_add(lane)), value, guard);
                }
            }
            Inst::AttrStore {
                src,
                address,
                count,
                guard,
            } => {
                if guard.is_always() {
                    for lane in 0..count {
                        let value = if src == 255 {
                            self.zero
                        } else {
                            self.reg(src.wrapping_add(lane))
                        };
                        self.write_attr(address + u32::from(lane) * 4, value)?;
                    }
                }
            }
            Inst::Plop {
                dest,
                lut,
                sources,
                guard,
            } => self.plop(dest, lut, sources, guard)?,
            Inst::Ldc {
                dest,
                addr,
                bank,
                offset,
                words,
                flat,
                guard,
            } => {
                self.ldc(dest, addr, bank, offset, words, flat, guard)?;
            }
            Inst::CBufLoad {
                dest,
                bank,
                byte,
                words,
                index,
                guard,
            } => {
                for word in 0..words {
                    let value = match index {
                        Some(reg) => self.cbuf_indexed(bank, byte / 4 + u32::from(word), reg)?,
                        None => self.cbuf_word(bank, byte / 4 + u32::from(word))?,
                    };
                    self.write(Dest::Ur(dest.wrapping_add(word)), value, guard);
                }
            }
            Inst::Atom {
                dest,
                data,
                addr,
                offset,
                one,
                guard,
            } => self.atom(dest, data, addr, offset, one, guard)?,
            Inst::Match { src, pred, guard } => self.warp_match(src, pred, guard)?,
            Inst::Transpose { dest, src, guard } => self.transpose(dest, src, guard)?,
            Inst::Swz {
                dest,
                a,
                b,
                lanes,
                guard,
            } => self.swz(dest, a, b, lanes, guard)?,
            Inst::Prmt {
                dest,
                a,
                c,
                selector,
                guard,
            } => self.prmt(dest, a, c, selector, guard)?,
            Inst::TexSize { dest, index, guard } => self.tex_size(dest, index, guard)?,
            Inst::Gather {
                dest,
                index,
                x,
                y,
                component,
                guard,
            } => {
                self.gather(dest, index, x, y, component, guard)?;
            }
            Inst::QueryLod {
                dest,
                index,
                coords,
                count,
                guard,
            } => {
                self.query_lod(dest, index, coords, count, guard)?;
            }
            Inst::TexGrad {
                dest,
                index,
                coords,
                deriv,
                count,
                mask,
                guard,
            } => {
                self.tex_grad(dest, index, coords, deriv, count, mask, guard)?;
            }
            Inst::Fetch {
                dest,
                index,
                coords,
                count,
                mask,
                guard,
            } => {
                self.fetch(dest, index, coords, count, mask, guard)?;
            }
            Inst::R2p {
                src,
                mask,
                byte,
                guard,
            } => self.r2p(src, mask, byte, guard)?,
            Inst::P2r {
                dest,
                src,
                mask,
                byte,
                uniform,
                guard,
            } => {
                self.p2r(dest, src, mask, byte, uniform, guard)?;
            }
            Inst::Vote {
                dest,
                pred,
                op,
                guard,
            } => self.vote(dest, pred, op, guard)?,
            Inst::Local {
                store,
                data,
                addr,
                offset,
                bytes,
                signed,
                words,
                guard,
            } => {
                self.local_mem(store, data, addr, offset, bytes, signed, words, guard)?;
            }
            Inst::Shuffle {
                dest,
                src,
                lane,
                lane_reg,
                guard,
            } => {
                let value = self.reg(src);
                let lane = match lane_reg {
                    Some(reg) => self.reg(reg),
                    None => self.uconst(lane),
                };
                let scope = self.uconst(3);
                let shuffled = self
                    .module
                    .with_id(345, self.uint_ty, &[scope, value, lane]);
                self.write(Dest::Reg(dest), shuffled, guard);
            }
            Inst::Special { dest, id, guard } => {
                let value = self.special(id)?;
                self.write(dest, value, guard);
            }
        }
        Ok(())
    }

    fn alu(
        &mut self,
        op: Alu,
        a: Operand,
        b: Operand,
        c: Operand,
        scale: u32,
        sat: bool,
    ) -> Result<u32, Error> {
        let value = match op {
            Alu::FMul | Alu::FAdd | Alu::FFma | Alu::FMin | Alu::FMax => {
                let left_bits = self.operand(a, true)?;
                let right_bits = self.operand(b, true)?;
                let third_bits = self.operand(c, true)?;
                let left = self.bitcast(self.float_ty, left_bits);
                let right = self.bitcast(self.float_ty, right_bits);
                let third = self.bitcast(self.float_ty, third_bits);
                let mut value = match op {
                    Alu::FAdd => self.module.with_id(129, self.float_ty, &[left, right]),
                    Alu::FFma => {
                        self.module
                            .ext(self.float_ty, self.glsl, 50, &[left, right, third])
                    }
                    Alu::FMin => self
                        .module
                        .ext(self.float_ty, self.glsl, 37, &[left, right]),
                    Alu::FMax => self
                        .module
                        .ext(self.float_ty, self.glsl, 40, &[left, right]),
                    _ => self.module.fmul(self.float_ty, left, right),
                };
                if !matches!(scale, 0 | 4) {
                    let factor = self.fconst(scale_bits(scale));
                    value = self.module.fmul(self.float_ty, value, factor);
                }
                if sat {
                    let zero = self.fconst(0);
                    let one = self.fconst(0x3f80_0000);
                    value = self
                        .module
                        .ext(self.float_ty, self.glsl, 43, &[value, zero, one]);
                }
                self.bitcast(self.uint_ty, value)
            }
            Alu::IAdd => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                self.module.with_id(128, self.uint_ty, &[left, right])
            }
            Alu::IMulAdd => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                let add = self.operand(c, false)?;
                let product = self.module.with_id(132, self.uint_ty, &[left, right]);
                self.module.with_id(128, self.uint_ty, &[product, add])
            }
            Alu::Shl => self.shift(196, a, b)?,
            Alu::Shr => self.shift(194, a, b)?,
            Alu::Sar => {
                let raw = self.operand(a, false)?;
                let left = self.bitcast(self.int_ty, raw);
                let amount = self.operand(b, false)?;
                let shifted = self.module.with_id(195, self.int_ty, &[left, amount]);
                self.bitcast(self.uint_ty, shifted)
            }
            Alu::Lop3 { lut } => self.lop3(a, b, c, lut)?,
            Alu::F2I { signed } => {
                let bits = self.operand(a, true)?;
                let float = self.bitcast(self.float_ty, bits);
                let trunc = self.module.ext(self.float_ty, self.glsl, 3, &[float]);
                let ty = if signed { self.int_ty } else { self.uint_ty };
                let opcode = if signed { 110 } else { 109 };
                let converted = self.module.with_id(opcode, ty, &[trunc]);
                if signed {
                    self.bitcast(self.uint_ty, converted)
                } else {
                    converted
                }
            }
            Alu::I2F { signed } => {
                let raw = self.operand(a, false)?;
                let (ty, opcode) = if signed {
                    (self.int_ty, 111)
                } else {
                    (self.uint_ty, 112)
                };
                let source = if signed {
                    self.bitcast(self.int_ty, raw)
                } else {
                    raw
                };
                let float = self.module.with_id(opcode, self.float_ty, &[source]);
                let _ = ty;
                self.bitcast(self.uint_ty, float)
            }
            Alu::IMnmx { signed, select } => self.imnmx(a, b, signed, select)?,
            Alu::Mufu { op } => self.mufu(op, a)?,
            Alu::HAdd2 => self.hadd(a, b)?,
            Alu::HMul2 => self.hmul(a, b)?,
            Alu::HFma => self.hfma(a, b, c)?,
            Alu::Popc => {
                let value = self.operand(a, false)?;
                self.module.with_id(205, self.uint_ty, &[value])
            }
            Alu::Flo => {
                let value = self.operand(a, false)?;
                let signed = self.bitcast(self.int_ty, value);
                let msb = self.module.ext(self.int_ty, self.glsl, 74, &[signed]);
                self.bitcast(self.uint_ty, msb)
            }
            Alu::BitRev => {
                let value = self.operand(a, false)?;
                self.module.with_id(204, self.uint_ty, &[value])
            }
            Alu::PackF16 => self.pack_f16(a, b)?,
            Alu::F2ip => self.f2ip(a, b)?,
            Alu::Redux => {
                let value = self.operand(a, false)?;
                let scope = self.uconst(3);
                self.module.with_id(scale, self.uint_ty, &[scope, 0, value])
            }
            Alu::Bits {
                cmp,
                floating,
                signed,
            } => {
                let flag = self.compare(floating, signed, cmp, a, b)?;
                let ones = self.uconst(u32::MAX);
                self.module
                    .with_id(169, self.uint_ty, &[flag, ones, self.zero])
            }
            Alu::Frnd { mode } => {
                let bits = self.operand(a, true)?;
                let value = self.bitcast(self.float_ty, bits);
                let op = match mode {
                    0 => 2,
                    1 => 8,
                    2 => 9,
                    _ => 3,
                };
                let rounded = self.module.ext(self.float_ty, self.glsl, op, &[value]);
                self.bitcast(self.uint_ty, rounded)
            }
            Alu::Sext => {
                let value = self.operand(a, false)?;
                let amount = self.operand(b, false)?;
                let widened = self.module.with_id(196, self.uint_ty, &[value, amount]);
                let signed = self.bitcast(self.int_ty, widened);
                let shifted = self.module.with_id(195, self.int_ty, &[signed, amount]);
                self.bitcast(self.uint_ty, shifted)
            }
            Alu::IAbs => {
                let value = self.operand(a, false)?;
                let signed = self.bitcast(self.int_ty, value);
                let neg = self.module.with_id(126, self.int_ty, &[signed]);
                let negative = self.bitcast(self.uint_ty, neg);
                let zero = self.bitcast(self.int_ty, self.zero);
                let flag = self.module.with_id(177, self.bool_ty, &[signed, zero]);
                self.module
                    .with_id(169, self.uint_ty, &[flag, negative, value])
            }
            Alu::LeaHi => {
                let value = self.operand(a, false)?;
                let amount = self.operand(b, false)?;
                let addend = self.operand(c, false)?;
                let shifted = self.module.with_id(194, self.uint_ty, &[value, amount]);
                self.module.with_id(128, self.uint_ty, &[shifted, addend])
            }
            Alu::MulHi => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                let pair = self.module.with_id(151, self.pair_ty, &[left, right]);
                self.module.with_id(81, self.uint_ty, &[pair, 1])
            }
        };
        Ok(value)
    }

    fn operand(&mut self, operand: Operand, floating: bool) -> Result<u32, Error> {
        let mut raw = match operand.val {
            Val::Reg(reg) => self.reg(reg),
            Val::Ur(reg) => {
                if reg >= 63 {
                    self.zero
                } else {
                    self.load(self.fn_uint, self.urs[reg as usize])
                }
            }
            Val::Imm(bits) => self.uconst(bits),
            Val::CBuf { bank, byte } => self.cbuf_word(bank, byte / 4)?,
        };
        if floating {
            let mut value = self.bitcast(self.float_ty, raw);
            if operand.abs {
                value = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
            }
            if operand.neg {
                value = self.module.fneg(self.float_ty, value);
            }
            raw = self.bitcast(self.uint_ty, value);
        } else if operand.neg {
            raw = self.module.with_id(130, self.uint_ty, &[self.zero, raw]);
        }
        Ok(raw)
    }

    fn write(&mut self, dest: Dest, value: u32, guard: Guard) {
        let var = match dest {
            Dest::Reg(255) | Dest::Ur(63) => return,
            Dest::Reg(reg) => self.regs[reg as usize],
            Dest::Ur(reg) => {
                if reg >= 64 {
                    return;
                }
                self.urs[reg as usize]
            }
        };
        let value = if guard.is_always() {
            value
        } else {
            let old = self.load(self.fn_uint, var);
            let cond = self.guard(guard);
            self.module.with_id(169, self.uint_ty, &[cond, value, old])
        };
        self.store(var, value);
    }

    fn compare(
        &mut self,
        floating: bool,
        signed: bool,
        cmp: Cmp,
        a: Operand,
        b: Operand,
    ) -> Result<u32, Error> {
        if let Cmp::Float(code) = cmp {
            if code == 0 {
                return Ok(self.false_id);
            }
            if code == 15 {
                return Ok(self.true_id);
            }
            let left = self.operand(a, true)?;
            let right = self.operand(b, true)?;
            let left = self.bitcast(self.float_ty, left);
            let right = self.bitcast(self.float_ty, right);
            if code == 7 || code == 8 {
                let a_nan = self.module.with_id(156, self.bool_ty, &[left]);
                let b_nan = self.module.with_id(156, self.bool_ty, &[right]);
                let any = self.module.with_id(166, self.bool_ty, &[a_nan, b_nan]);
                return Ok(if code == 8 {
                    any
                } else {
                    self.module.with_id(168, self.bool_ty, &[any])
                });
            }
            let opcode = match code & 7 {
                1 => 184,
                2 => 180,
                3 => 188,
                4 => 186,
                5 => 182,
                6 => 190,
                _ => unreachable!(),
            } + u32::from(code >= 8);
            return Ok(self.module.with_id(opcode, self.bool_ty, &[left, right]));
        }
        if matches!(cmp, Cmp::False) {
            return Ok(self.false_id);
        }
        if matches!(cmp, Cmp::True) {
            return Ok(self.true_id);
        }
        let left = self.operand(a, floating)?;
        let right = self.operand(b, floating)?;
        let opcode = if floating {
            match cmp {
                Cmp::Lt => 184,
                Cmp::Eq => 180,
                Cmp::Le => 188,
                Cmp::Gt => 186,
                Cmp::Ne => 182,
                Cmp::Ge => 190,
                _ => 180,
            }
        } else if signed {
            match cmp {
                Cmp::Lt => 177,
                Cmp::Eq => 170,
                Cmp::Le => 179,
                Cmp::Gt => 173,
                Cmp::Ne => 171,
                Cmp::Ge => 175,
                _ => 170,
            }
        } else {
            match cmp {
                Cmp::Lt => 176,
                Cmp::Eq => 170,
                Cmp::Le => 178,
                Cmp::Gt => 172,
                Cmp::Ne => 171,
                Cmp::Ge => 174,
                _ => 170,
            }
        };
        let left = if !floating && signed {
            self.bitcast(self.int_ty, left)
        } else {
            left
        };
        let right = if !floating && signed {
            self.bitcast(self.int_ty, right)
        } else {
            right
        };
        let left = if floating {
            self.bitcast(self.float_ty, left)
        } else {
            left
        };
        let right = if floating {
            self.bitcast(self.float_ty, right)
        } else {
            right
        };
        Ok(self.module.with_id(opcode, self.bool_ty, &[left, right]))
    }

    fn shift(&mut self, opcode: u32, a: Operand, b: Operand) -> Result<u32, Error> {
        let left = self.operand(a, false)?;
        let amount = self.operand(b, false)?;
        Ok(self.module.with_id(opcode, self.uint_ty, &[left, amount]))
    }

    fn lop3(&mut self, a: Operand, b: Operand, c: Operand, lut: u8) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let c = self.operand(c, false)?;
        let ones = self.uconst(u32::MAX);
        let mut acc = self.zero;
        for bit in 0..8 {
            if lut & (1 << bit) == 0 {
                continue;
            }
            let mut term = ones;
            term = self.mask(term, a, bit & 4 != 0);
            term = self.mask(term, b, bit & 2 != 0);
            term = self.mask(term, c, bit & 1 != 0);
            acc = self.module.with_id(197, self.uint_ty, &[acc, term]);
        }
        Ok(acc)
    }

    fn mask(&mut self, term: u32, value: u32, positive: bool) -> u32 {
        let value = if positive {
            value
        } else {
            self.module.with_id(200, self.uint_ty, &[value])
        };
        self.module.with_id(199, self.uint_ty, &[term, value])
    }

    fn imnmx(&mut self, a: Operand, b: Operand, signed: bool, select: Guard) -> Result<u32, Error> {
        let left = self.operand(a, false)?;
        let right = self.operand(b, false)?;
        let cmp = if signed { 177 } else { 176 };
        let l = if signed {
            self.bitcast(self.int_ty, left)
        } else {
            left
        };
        let r = if signed {
            self.bitcast(self.int_ty, right)
        } else {
            right
        };
        let less = self.module.with_id(cmp, self.bool_ty, &[l, r]);
        let minimum = self.guard(select);
        let take_left = self.module.with_id(164, self.bool_ty, &[less, minimum]);
        Ok(self
            .module
            .with_id(169, self.uint_ty, &[take_left, left, right]))
    }

    fn mufu(&mut self, op: u8, a: Operand) -> Result<u32, Error> {
        let raw = self.operand(a, true)?;
        let mut value = self.bitcast(self.float_ty, raw);
        if op <= 1 {
            let tau = self.fconst(0x40c9_0fdb);
            value = self.module.fmul(self.float_ty, value, tau);
        }
        value = match op {
            0 => self.module.ext(self.float_ty, self.glsl, 14, &[value]),
            1 => self.module.ext(self.float_ty, self.glsl, 13, &[value]),
            2 => self.module.ext(self.float_ty, self.glsl, 29, &[value]),
            3 => self.module.ext(self.float_ty, self.glsl, 30, &[value]),
            4 => {
                let one = self.fconst(0x3f80_0000);
                self.module.with_id(136, self.float_ty, &[one, value])
            }
            5 => self.module.ext(self.float_ty, self.glsl, 32, &[value]),
            8 => self.module.ext(self.float_ty, self.glsl, 31, &[value]),
            9 => self.module.ext(self.float_ty, self.glsl, 21, &[value]),
            _ => {
                return Err(Error::Mode {
                    index: 0,
                    opcode: 0,
                });
            }
        };
        Ok(self.bitcast(self.uint_ty, value))
    }

    fn hadd(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let left = self.unpack(a);
        let right = self.unpack(b);
        let x = self.module.with_id(129, self.float_ty, &[left.0, right.0]);
        let y = self.module.with_id(129, self.float_ty, &[left.1, right.1]);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    fn hmul(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let left = self.unpack(a);
        let right = self.unpack(b);
        let x = self.module.with_id(133, self.float_ty, &[left.0, right.0]);
        let y = self.module.with_id(133, self.float_ty, &[left.1, right.1]);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    fn hfma(&mut self, a: Operand, b: Operand, c: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let c = self.operand(c, false)?;
        let left = self.unpack(a);
        let right = self.unpack(b);
        let add = self.unpack(c);
        let x = self
            .module
            .ext(self.float_ty, self.glsl, 50, &[left.0, right.0, add.0]);
        let y = self
            .module
            .ext(self.float_ty, self.glsl, 50, &[left.1, right.1, add.1]);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    fn pack_f16(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let x = self.bitcast(self.float_ty, a);
        let y = self.bitcast(self.float_ty, b);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    fn f2ip(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let scale = self.fconst(0x437f_0000);
        let left = self.bitcast(self.float_ty, a);
        let right = self.bitcast(self.float_ty, b);
        let left = self.module.fmul(self.float_ty, left, scale);
        let right = self.module.fmul(self.float_ty, right, scale);
        let left = self.module.with_id(109, self.uint_ty, &[left]);
        let right = self.module.with_id(109, self.uint_ty, &[right]);
        let mask = self.uconst(0xff);
        let left = self.module.with_id(199, self.uint_ty, &[left, mask]);
        let right = self.module.with_id(199, self.uint_ty, &[right, mask]);
        let eight = self.uconst(8);
        let right = self.module.with_id(196, self.uint_ty, &[right, eight]);
        Ok(self.module.with_id(197, self.uint_ty, &[left, right]))
    }

    fn unpack(&mut self, value: u32) -> (u32, u32) {
        let pair = self.module.ext(self.vec2, self.glsl, 62, &[value]);
        let x = self.module.with_id(81, self.float_ty, &[pair, 0]);
        let y = self.module.with_id(81, self.float_ty, &[pair, 1]);
        (x, y)
    }

    fn plop(&mut self, dest: u8, lut: u8, sources: [Guard; 3], guard: Guard) -> Result<(), Error> {
        if dest >= 7 {
            return Ok(());
        }
        let mut index = self.zero;
        for (lane, source) in sources.into_iter().enumerate() {
            let bit = self.guard(source);
            let one = self
                .module
                .with_id(169, self.uint_ty, &[bit, self.one, self.zero]);
            let shifted = if lane == 2 {
                one
            } else {
                let amount = self.uconst(2 - lane as u32);
                self.module.with_id(196, self.uint_ty, &[one, amount])
            };
            index = self.module.with_id(197, self.uint_ty, &[index, shifted]);
        }
        let table = self.uconst(u32::from(lut));
        let shifted = self.module.with_id(194, self.uint_ty, &[table, index]);
        let bit = self.module.with_id(199, self.uint_ty, &[shifted, self.one]);
        let flag = self.module.with_id(171, self.bool_ty, &[bit, self.zero]);
        let flag = if guard.is_always() {
            flag
        } else {
            let old = self.module.load(self.bool_ty, self.preds[dest as usize]);
            let cond = self.guard(guard);
            self.module.with_id(169, self.bool_ty, &[cond, flag, old])
        };
        self.store(self.preds[dest as usize], flag);
        Ok(())
    }

    fn ldc(
        &mut self,
        dest: u8,
        addr: u8,
        bank: u32,
        offset: i32,
        words: u8,
        flat: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = self.reg(addr);
        let disp = self.uconst(offset as u32);
        let sum = self.module.with_id(128, self.uint_ty, &[base, disp]);
        if let Some(native) = &self.native {
            let site = native.site;
            for lane in 0..words {
                let bump = self.uconst(u32::from(lane) * 4);
                let at = self.module.with_id(128, self.uint_ty, &[sum, bump]);
                let (bank, byte) = if flat {
                    let shift = self.uconst(16);
                    let bank = self.module.with_id(194, self.uint_ty, &[at, shift]);
                    let mask = self.uconst(0xffff);
                    let byte = self.module.with_id(199, self.uint_ty, &[at, mask]);
                    (bank, byte)
                } else {
                    (self.uconst(bank), at)
                };
                let value = self.native_cbuf(bank, byte, site);
                self.write(Dest::Reg(dest.wrapping_add(lane)), value, guard);
            }
            return Ok(());
        }
        let two = self.uconst(2);
        let word = self.module.with_id(194, self.uint_ty, &[sum, two]);
        for lane in 0..words {
            let index = if flat {
                let bump = self.uconst(u32::from(lane));
                self.module.with_id(128, self.uint_ty, &[word, bump])
            } else {
                let bank_base = self.uconst(bank * 16384 + u32::from(lane));
                self.module.with_id(128, self.uint_ty, &[bank_base, word])
            };
            let pointer = self
                .module
                .access_chain(self.sb_uint, self.cbuf, &[self.index0, index]);
            let value = self.module.load(self.uint_ty, pointer);
            self.write(Dest::Reg(dest.wrapping_add(lane)), value, guard);
        }
        Ok(())
    }

    fn swz(&mut self, dest: u8, a: u8, b: u8, lanes: u32, guard: Guard) -> Result<(), Error> {
        let a_bits = self.reg(a);
        let b_bits = self.reg(b);
        let a = self.unpack(a_bits);
        let b = self.unpack(b_bits);
        let zero = self.fconst(0);
        let mut out = [zero, zero];
        for lane in 0..2 {
            let code = (lanes >> (lane * 2)) & 3;
            let (left, right) = if lane == 0 { (a.0, b.0) } else { (a.1, b.1) };
            out[lane] = match code {
                1 => self.module.with_id(131, self.float_ty, &[left, right]),
                2 => self.module.with_id(131, self.float_ty, &[right, left]),
                3 => right,
                _ => self.module.with_id(129, self.float_ty, &[left, right]),
            };
        }
        let pair = self.module.with_id(80, self.vec2, &out);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(dest), packed, guard);
        Ok(())
    }

    fn prmt(&mut self, dest: u8, a: u8, c: u8, selector: u32, guard: Guard) -> Result<(), Error> {
        let a = self.reg(a);
        let c = self.reg(c);
        let mut acc = self.zero;
        for lane in 0..4 {
            let select = (selector >> (lane * 4)) & 0xf;
            let source = if select & 4 == 0 { a } else { c };
            let position = (select & 3) * 8;
            let amount = self.uconst(position);
            let shifted = self.module.with_id(194, self.uint_ty, &[source, amount]);
            let byte = if select & 8 == 0 {
                let mask = self.uconst(0xff);
                self.module.with_id(199, self.uint_ty, &[shifted, mask])
            } else {
                let sign_at = self.uconst(7);
                let sign = self.module.with_id(194, self.uint_ty, &[shifted, sign_at]);
                let bit = self.module.with_id(199, self.uint_ty, &[sign, self.one]);
                let flag = self.module.with_id(171, self.bool_ty, &[bit, self.zero]);
                let ones = self.uconst(0xff);
                self.module
                    .with_id(169, self.uint_ty, &[flag, ones, self.zero])
            };
            let place = self.uconst(lane * 8);
            let placed = self.module.with_id(196, self.uint_ty, &[byte, place]);
            acc = self.module.with_id(197, self.uint_ty, &[acc, placed]);
        }
        self.write(Dest::Reg(dest), acc, guard);
        Ok(())
    }

    fn tex_size(&mut self, dest: u8, index: u32, guard: Guard) -> Result<(), Error> {
        let (var, element, sampled_ty, image_ty) = self.images[&1];
        let index = self.uconst(index);
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        let image = self.module.with_id(100, image_ty, &[sampled]);
        let lod = self.zero;
        let size = self.module.with_id(103, self.vec2u, &[image, lod]);
        let bits = self.module.with_id(81, self.uint_ty, &[size, 0]);
        self.write(Dest::Reg(dest), bits, guard);
        Ok(())
    }

    fn cbuf_word(&mut self, bank: u32, word: u32) -> Result<u32, Error> {
        if let Some(native) = &self.native {
            let site = native.site;
            if bank == 24 {
                return Ok(self.zero);
            }
            let bank = self.uconst(bank);
            let byte = self.uconst(word * 4);
            return Ok(self.native_cbuf(bank, byte, site));
        }
        let index = self.uconst(bank * 16384 + word);
        let pointer = self
            .module
            .access_chain(self.sb_uint, self.cbuf, &[self.index0, index]);
        Ok(self.module.load(self.uint_ty, pointer))
    }

    fn cbuf_indexed(&mut self, bank: u32, word: u32, reg: u8) -> Result<u32, Error> {
        if let Some(native) = &self.native {
            let site = native.site;
            if bank == 24 {
                return Ok(self.zero);
            }
            let base = self.uconst(word * 4);
            let index = self.reg(reg);
            let byte = self.module.with_id(128, self.uint_ty, &[base, index]);
            let bank = self.uconst(bank);
            return Ok(self.native_cbuf(bank, byte, site));
        }
        let base = self.uconst(bank * 16384 + word);
        let index = self.reg(reg);
        let two = self.uconst(2);
        let shifted = self.module.with_id(194, self.uint_ty, &[index, two]);
        let sum = self.module.with_id(128, self.uint_ty, &[base, shifted]);
        let cbuf = self.cbuf;
        let element = self.sb_uint;
        let pointer = self.module.access_chain(element, cbuf, &[self.index0, sum]);
        Ok(self.module.load(self.uint_ty, pointer))
    }

    fn warp_match(&mut self, src: u8, pred: u8, guard: Guard) -> Result<(), Error> {
        if pred >= 7 {
            return Ok(());
        }
        let value = self.reg(src);
        let scope = self.uconst(3);
        let same = self.module.with_id(336, self.bool_ty, &[scope, value]);
        let old = self.module.load(self.bool_ty, self.preds[pred as usize]);
        let chosen = if guard.is_always() {
            same
        } else {
            let cond = self.guard(guard);
            self.module.with_id(169, self.bool_ty, &[cond, same, old])
        };
        self.store(self.preds[pred as usize], chosen);
        Ok(())
    }

    fn transpose(&mut self, dest: u8, src: u8, guard: Guard) -> Result<(), Error> {
        let value = self.reg(src);
        let lane = self.native_lane();
        let three = self.uconst(3);
        let eight = self.uconst(8);
        let four = self.uconst(4);
        let low = self.module.with_id(199, self.uint_ty, &[lane, three]);
        let base = self.module.with_id(132, self.uint_ty, &[low, eight]);
        let high = self.module.with_id(194, self.uint_ty, &[lane, three]);
        let from = self.module.with_id(128, self.uint_ty, &[base, high]);
        let row = self.native_shuffle(value, from);
        let other_lane = self.module.with_id(128, self.uint_ty, &[from, four]);
        let other = self.native_shuffle(value, other_lane);
        let low_half = self.uconst(0xffff);
        let row_low = self.module.with_id(199, self.uint_ty, &[row, low_half]);
        let sixteen = self.uconst(16);
        let other_high = self.module.with_id(196, self.uint_ty, &[other, sixteen]);
        let packed = self
            .module
            .with_id(197, self.uint_ty, &[row_low, other_high]);
        self.write(Dest::Reg(dest), packed, guard);
        Ok(())
    }

    fn atom(
        &mut self,
        dest: u8,
        data: u8,
        addr: u8,
        offset: i32,
        one: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = if addr == 255 {
            self.zero
        } else {
            self.reg(addr)
        };
        let disp = self.uconst(offset as u32);
        let address = self.module.with_id(128, self.uint_ty, &[base, disp]);
        let two = self.uconst(2);
        let index = self.module.with_id(194, self.uint_ty, &[address, two]);
        let memory = self.memory;
        let element = self.sb_uint;
        let pointer = self
            .module
            .access_chain(element, memory, &[self.index0, index]);
        let value = if one {
            self.one
        } else if data == 255 {
            self.zero
        } else {
            self.reg(data)
        };
        let scope = self.uconst(1);
        let semantics = self.uconst(0x48);
        let old = self
            .module
            .with_id(234, self.uint_ty, &[pointer, scope, semantics, value]);
        if dest != 255 {
            self.write(Dest::Reg(dest), old, guard);
        }
        Ok(())
    }

    fn memory(
        &mut self,
        store: bool,
        data: u8,
        addr: u8,
        offset: i32,
        bytes: u8,
        signed: bool,
        words: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = self.reg(addr);
        let disp = self.uconst(offset as u32);
        let address = self.module.with_id(128, self.uint_ty, &[base, disp]);
        for word in 0..words {
            let bump = self.uconst(u32::from(word) * u32::from(bytes));
            let at = self.module.with_id(128, self.uint_ty, &[address, bump]);
            let two = self.uconst(2);
            let index = self.module.with_id(194, self.uint_ty, &[at, two]);
            let pointer =
                self.module
                    .access_chain(self.sb_uint, self.memory, &[self.index0, index]);
            if store {
                if guard.is_always() {
                    let stored = self.reg(data.wrapping_add(word));
                    self.module.store(pointer, stored);
                }
            } else {
                let loaded = self.module.load(self.uint_ty, pointer);
                let value = if bytes == 4 {
                    loaded
                } else {
                    let three = self.uconst(3);
                    let masked_addr = self.module.with_id(199, self.uint_ty, &[at, three]);
                    let shift = self
                        .module
                        .with_id(196, self.uint_ty, &[masked_addr, three]);
                    let mask = self.uconst(if bytes == 1 { 0xff } else { 0xffff });
                    let shifted = self.module.with_id(194, self.uint_ty, &[loaded, shift]);
                    let masked = self.module.with_id(199, self.uint_ty, &[shifted, mask]);
                    if signed {
                        self.sign_extend(masked, bytes)
                    } else {
                        masked
                    }
                };
                self.write(Dest::Reg(data.wrapping_add(word)), value, guard);
            }
        }
        Ok(())
    }

    fn sign_extend(&mut self, value: u32, bytes: u8) -> u32 {
        let shift = self.uconst(if bytes == 1 { 24 } else { 16 });
        let left = self.module.with_id(196, self.uint_ty, &[value, shift]);
        let signed = self.bitcast(self.int_ty, left);
        let shifted = self.module.with_id(195, self.int_ty, &[signed, shift]);
        self.bitcast(self.uint_ty, shifted)
    }

    fn implicit_lod(&self) -> bool {
        matches!(self.stage, Stage::Fragment)
    }

    fn sampled(&mut self, index: u32) -> (u32, u32) {
        let (var, element, sampled_ty, _) = self.images[&1];
        let index = self.uconst(index);
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        (sampled, index)
    }

    fn write_vec4_mask(&mut self, dest: u8, vector: u32, mask: u8, guard: Guard, float: bool) {
        let mut slot = 0u8;
        for component in 0u32..4 {
            if mask & (1 << component) == 0 {
                continue;
            }
            let ty = if float { self.float_ty } else { self.uint_ty };
            let lane = self.module.with_id(81, ty, &[vector, component]);
            let bits = if float {
                self.bitcast(self.uint_ty, lane)
            } else {
                lane
            };
            self.write(Dest::Reg(dest.wrapping_add(slot)), bits, guard);
            slot += 1;
        }
    }

    fn gather(
        &mut self,
        dest: u8,
        index: u32,
        x: u8,
        y: u8,
        component: u32,
        guard: Guard,
    ) -> Result<(), Error> {
        let (sampled, _) = self.sampled(index);
        let x = self.reg(x);
        let y = self.reg(y);
        let x = self.bitcast(self.float_ty, x);
        let y = self.bitcast(self.float_ty, y);
        let coord = self.module.with_id(80, self.vec2, &[x, y]);
        let comp = self.uconst(component);
        let taps = if self.implicit_lod() {
            self.module.with_id(96, self.vec4, &[sampled, coord, comp])
        } else {
            let lod = self.fconst(0);
            self.module
                .with_id(88, self.vec4, &[sampled, coord, 2, lod])
        };
        self.write_vec4_mask(dest, taps, 0xf, guard, true);
        Ok(())
    }

    fn query_lod(
        &mut self,
        dest: u8,
        index: u32,
        coords: [u8; 3],
        count: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let (sampled, _) = self.sampled(index);
        let _ = count;
        let x = self.reg(coords[0]);
        let y = self.reg(coords[1]);
        let x = self.bitcast(self.float_ty, x);
        let y = self.bitcast(self.float_ty, y);
        let coord = self.module.with_id(80, self.vec2, &[x, y]);
        if !self.implicit_lod() {
            self.write(Dest::Reg(dest), self.zero, guard);
            return Ok(());
        }
        let lod = self.module.with_id(105, self.vec2, &[sampled, coord]);
        let raw = self.module.with_id(81, self.float_ty, &[lod, 0]);
        let scale = self.fconst(0x4380_0000);
        let scaled = self.module.fmul(self.float_ty, raw, scale);
        let fixed = self.module.with_id(110, self.int_ty, &[scaled]);
        let bits = self.bitcast(self.uint_ty, fixed);
        self.write(Dest::Reg(dest), bits, guard);
        Ok(())
    }

    fn tex_grad(
        &mut self,
        dest: u8,
        index: u32,
        coords: [u8; 3],
        deriv: u8,
        count: u8,
        mask: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let _ = count;
        let (sampled, _) = self.sampled(index);
        let x = self.reg(coords[0]);
        let y = self.reg(coords[1]);
        let d0 = self.reg(deriv);
        let d1 = self.reg(deriv.wrapping_add(1));
        let d2 = self.reg(deriv.wrapping_add(2));
        let d3 = self.reg(deriv.wrapping_add(3));
        let x = self.bitcast(self.float_ty, x);
        let y = self.bitcast(self.float_ty, y);
        let coord = self.module.with_id(80, self.vec2, &[x, y]);
        let dx0 = self.bitcast(self.float_ty, d0);
        let dx1 = self.bitcast(self.float_ty, d1);
        let dy0 = self.bitcast(self.float_ty, d2);
        let dy1 = self.bitcast(self.float_ty, d3);
        let dx = self.module.with_id(80, self.vec2, &[dx0, dx1]);
        let dy = self.module.with_id(80, self.vec2, &[dy0, dy1]);
        let sampled_vec = self
            .module
            .with_id(88, self.vec4, &[sampled, coord, 4, dx, dy]);
        self.write_vec4_mask(dest, sampled_vec, mask, guard, true);
        Ok(())
    }

    fn fetch(
        &mut self,
        dest: u8,
        index: u32,
        coords: [u8; 3],
        count: u8,
        mask: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let (var, element, sampled_ty, image_ty) = self.images[&1];
        let index = self.uconst(index);
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        let image = self.module.with_id(100, image_ty, &[sampled]);
        let _ = count;
        let x = self.reg(coords[0]);
        let y = self.reg(coords[1]);
        let coord = self.module.with_id(80, self.vec2u, &[x, y]);
        let fetched = self.module.with_id(95, self.vec4, &[image, coord]);
        self.write_vec4_mask(dest, fetched, mask, guard, true);
        Ok(())
    }

    fn r2p(&mut self, src: u8, mask: u32, byte: u32, guard: Guard) -> Result<(), Error> {
        let value = self.reg(src);
        let shift = self.uconst(byte * 8);
        let byte_val = self.module.with_id(194, self.uint_ty, &[value, shift]);
        let cond = self.guard(guard);
        for bit in 0..7 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let amount = self.uconst(bit);
            let shifted = self.module.with_id(194, self.uint_ty, &[byte_val, amount]);
            let isolated = self.module.with_id(199, self.uint_ty, &[shifted, self.one]);
            let flag = self
                .module
                .with_id(171, self.bool_ty, &[isolated, self.zero]);
            let old = self.module.load(self.bool_ty, self.preds[bit as usize]);
            let chosen = if guard.is_always() {
                flag
            } else {
                self.module.with_id(169, self.bool_ty, &[cond, flag, old])
            };
            self.store(self.preds[bit as usize], chosen);
        }
        Ok(())
    }

    fn p2r(
        &mut self,
        dest: u8,
        src: u8,
        mask: u32,
        byte: u32,
        uniform: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let mut bits = self.zero;
        for bit in 0..7 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let pointer = if uniform {
                self.upreds[bit]
            } else {
                self.preds[bit]
            };
            let flag = self.module.load(self.bool_ty, pointer);
            let bit_value = self.uconst(1 << bit);
            let one = self
                .module
                .with_id(169, self.uint_ty, &[flag, bit_value, self.zero]);
            bits = self.module.with_id(197, self.uint_ty, &[bits, one]);
        }
        let base = self.reg(src);
        let shift = self.uconst(byte * 8);
        let clear = self.uconst(!(0xffu32 << (byte * 8)));
        let kept = self.module.with_id(199, self.uint_ty, &[base, clear]);
        let placed = self.module.with_id(196, self.uint_ty, &[bits, shift]);
        let merged = self.module.with_id(197, self.uint_ty, &[kept, placed]);
        let target = if uniform {
            Dest::Ur(dest)
        } else {
            Dest::Reg(dest)
        };
        self.write(target, merged, guard);
        Ok(())
    }

    fn vote(&mut self, dest: Dest, pred: Guard, op: u8, guard: Guard) -> Result<(), Error> {
        let flag = self.guard(pred);
        let scope = self.uconst(3);
        let value = if op == 2 {
            let ballot = self.module.with_id(339, self.vec4u, &[scope, flag]);
            self.module.with_id(81, self.uint_ty, &[ballot, 0])
        } else {
            let opcode = if op == 0 { 334 } else { 335 };
            let bit = self.module.with_id(opcode, self.bool_ty, &[scope, flag]);
            self.module
                .with_id(169, self.uint_ty, &[bit, self.one, self.zero])
        };
        self.write(dest, value, guard);
        Ok(())
    }

    fn local_mem(
        &mut self,
        store: bool,
        data: u8,
        addr: u8,
        offset: u32,
        bytes: u8,
        signed: bool,
        words: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = if addr == 255 {
            self.zero
        } else {
            self.reg(addr)
        };
        let disp = self.uconst(offset);
        let sum = self.module.with_id(128, self.uint_ty, &[base, disp]);
        let two = self.uconst(2);
        let word = self.module.with_id(194, self.uint_ty, &[sum, two]);
        let space = self.local;
        let element = self.sb_uint;
        for lane in 0..words {
            let bump = self.uconst(u32::from(lane));
            let index = self.module.with_id(128, self.uint_ty, &[word, bump]);
            let pointer = self
                .module
                .access_chain(element, space, &[self.index0, index]);
            if store {
                let stored = if data == 255 {
                    self.zero
                } else {
                    self.reg(data.wrapping_add(lane))
                };
                if guard.is_always() {
                    self.module.store(pointer, stored);
                }
            } else if data != 255 {
                let loaded = self.module.load(self.uint_ty, pointer);
                let value = if bytes == 4 || signed { loaded } else { loaded };
                self.write(Dest::Reg(data.wrapping_add(lane)), value, guard);
            }
        }
        Ok(())
    }

    fn tex(
        &mut self,
        dest: u8,
        index: u32,
        index_reg: Option<u8>,
        dim: u8,
        regs: [u8; 4],
        mask: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let (key, coords) = match dim {
            2 | 3 => (dim, 3u8),
            _ => (1, 2),
        };
        let Some((var, element, sampled_ty, _)) = self.images.get(&key).copied() else {
            return Err(Error::Mode {
                index: 0,
                opcode: 0,
            });
        };
        let index = match index_reg {
            Some(reg) => self.reg(reg),
            None => self.uconst(index),
        };
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        let mut values = Vec::new();
        for lane in 0..coords {
            let raw = if lane < 4 {
                self.reg(regs[lane as usize])
            } else {
                self.zero
            };
            values.push(self.bitcast(self.float_ty, raw));
        }
        let coord_ty = match coords {
            1 => self.float_ty,
            3 => self.vec3f,
            4 => self.vec4,
            _ => self.vec2,
        };
        let coord = if coords == 1 {
            values[0]
        } else {
            self.module.with_id(80, coord_ty, &values)
        };
        let sampled_vec = if self.implicit_lod() {
            self.module.with_id(87, self.vec4, &[sampled, coord])
        } else {
            let lod = self.fconst(0);
            self.module
                .with_id(88, self.vec4, &[sampled, coord, 2, lod])
        };
        let mut slot = 0u8;
        for component in 0u32..4 {
            if mask & (1 << component) == 0 {
                continue;
            }
            let lane = self
                .module
                .with_id(81, self.float_ty, &[sampled_vec, component]);
            let bits = self.bitcast(self.uint_ty, lane);
            self.write(Dest::Reg(dest.wrapping_add(slot)), bits, guard);
            slot += 1;
        }
        Ok(())
    }

    fn read_attr(&mut self, stage: Stage, address: u32, _load: bool) -> Result<u32, Error> {
        let Some(slot) = attribute::slot(address) else {
            if self.native.is_some() {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            return Ok(self.zero);
        };
        let float = match (slot, stage) {
            (Slot::Position(component), Stage::Fragment) | (Slot::FragCoord(component), _) => {
                let var = *self
                    .inputs
                    .get(&Slot::FragCoord(0))
                    .ok_or(Error::Attribute {
                        index: 0,
                        address: address as u16,
                    })?;
                let index = self.uconst(u32::from(component));
                let pointer = self.module.access_chain(self.in_float, var, &[index]);
                self.module.load(self.float_ty, pointer)
            }
            (Slot::User { .. }, _) => {
                let var = *self.inputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let ty = self
                    .input_types
                    .get(&slot)
                    .copied()
                    .unwrap_or(self.float_ty);
                let value = self.module.load(ty, var);
                return Ok(if ty == self.uint_ty {
                    value
                } else {
                    self.bitcast(self.uint_ty, value)
                });
            }
            (Slot::VertexIndex | Slot::InstanceIndex | Slot::PrimitiveId, _) => {
                let var = *self.inputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                return Ok(self.module.load(self.uint_ty, var));
            }
            (Slot::FrontFacing, _) => {
                let var = *self.inputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let bit = self.module.load(self.bool_ty, var);
                return Ok(self
                    .module
                    .with_id(169, self.uint_ty, &[bit, self.one, self.zero]));
            }
            _ if self.native.is_some() => {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            _ => return Ok(self.zero),
        };
        Ok(self.bitcast(self.uint_ty, float))
    }

    fn write_attr(&mut self, address: u32, value: u32) -> Result<(), Error> {
        let Some(slot) = attribute::slot(address) else {
            if self.native.is_some() {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            return Ok(());
        };
        match slot {
            Slot::ShadingRate => {
                let variable = *self.outputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let value = self.native_map_rate(value)?;
                self.module.store(variable, value);
            }
            Slot::Position(component) => {
                let position = self.position.ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let float = self.bitcast(self.float_ty, value);
                self.store_position(position, u32::from(component), float);
            }
            Slot::User { .. } => {
                let var = *self.outputs.get(&slot).ok_or(Error::Attribute {
                    index: 0,
                    address: address as u16,
                })?;
                let float = self.bitcast(self.float_ty, value);
                self.module.store(var, float);
            }
            _ if self.native.is_some() => {
                return Err(Error::Attribute {
                    index: self.native.as_ref().unwrap().site as usize / 16,
                    address: address as u16,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn special(&mut self, id: u32) -> Result<u32, Error> {
        if matches!(id, 17 | 29)
            && self
                .native
                .as_ref()
                .is_some_and(|n| n.vertex_stage.is_some())
        {
            return self.native_vertex_special(id);
        }
        match id {
            0 | 56..=60 => {
                let lane = self.native_lane();
                if id == 0 {
                    return Ok(lane);
                }
                let shifted = self.module.with_id(196, self.uint_ty, &[self.one, lane]);
                if id == 56 {
                    return Ok(shifted);
                }
                let lt = self.module.with_id(130, self.uint_ty, &[shifted, self.one]);
                let le = self.module.with_id(197, self.uint_ty, &[lt, shifted]);
                Ok(match id {
                    57 => lt,
                    58 => le,
                    59 => self.module.with_id(200, self.uint_ty, &[le]),
                    _ => self.module.with_id(200, self.uint_ty, &[lt]),
                })
            }
            19 => {
                let var = self.builtins.get(&23).copied().ok_or(Error::Mode {
                    index: 0,
                    opcode: 0,
                })?;
                let bit = self.module.load(self.bool_ty, var);
                Ok(self
                    .module
                    .with_id(169, self.uint_ty, &[bit, self.one, self.zero]))
            }
            33 | 34 | 35 => self.vec_lane(27, id - 33),
            37 | 38 | 39 => self.vec_lane(26, id - 37),
            32 => self.packed_tid(),
            132 if self.native.is_some() => {
                if self.stage != Stage::Fragment {
                    return Err(Error::Mode {
                        index: 0,
                        opcode: 132,
                    });
                }
                let rate = self.builtin_uint(4444);
                let mask = self.uconst(3);
                let two = self.uconst(2);
                let width = self.module.with_id(194, self.uint_ty, &[rate, two]);
                let width = self.module.with_id(199, self.uint_ty, &[width, mask]);
                let height = self.module.with_id(199, self.uint_ty, &[rate, mask]);
                let width = self.module.with_id(196, self.uint_ty, &[self.one, width]);
                let height = self.module.with_id(196, self.uint_ty, &[self.one, height]);
                let eight = self.uconst(8);
                let sixteen = self.uconst(16);
                let width = self.module.with_id(196, self.uint_ty, &[width, eight]);
                let height = self.module.with_id(196, self.uint_ty, &[height, sixteen]);
                Ok(self.module.with_id(197, self.uint_ty, &[width, height]))
            }
            132 => Ok(self.uconst(0x0001_0100)),
            _ if self.native.is_some() => Err(Error::Mode {
                index: self.native.as_ref().unwrap().site as usize / 16,
                opcode: id,
            }),
            _ => Ok(self.zero),
        }
    }

    fn builtin_uint(&mut self, builtin: u32) -> u32 {
        let Some(var) = self.builtins.get(&builtin).copied() else {
            return self.zero;
        };
        self.module.load(self.uint_ty, var)
    }

    fn vec_lane(&mut self, builtin: u32, lane: u32) -> Result<u32, Error> {
        let var = self.builtins.get(&builtin).copied().ok_or(Error::Mode {
            index: 0,
            opcode: 0,
        })?;
        let loaded = self.module.load(self.vec3u, var);
        Ok(self.module.with_id(81, self.uint_ty, &[loaded, lane]))
    }

    fn packed_tid(&mut self) -> Result<u32, Error> {
        let x = self.vec_lane(27, 0)?;
        let y = self.vec_lane(27, 1)?;
        let z = self.vec_lane(27, 2)?;
        let sixteen = self.uconst(16);
        let twenty_six = self.uconst(26);
        let y = self.module.with_id(196, self.uint_ty, &[y, sixteen]);
        let z = self.module.with_id(196, self.uint_ty, &[z, twenty_six]);
        let xy = self.module.with_id(197, self.uint_ty, &[x, y]);
        Ok(self.module.with_id(197, self.uint_ty, &[xy, z]))
    }

    fn bitcast(&mut self, ty: u32, value: u32) -> u32 {
        self.module.with_id(124, ty, &[value])
    }

    fn reg(&mut self, index: u8) -> u32 {
        if index == 255 {
            self.zero
        } else {
            self.load(self.fn_uint, self.regs[index as usize])
        }
    }

    fn load(&mut self, _pointer_ty: u32, var: u32) -> u32 {
        self.module.load(self.uint_ty, var)
    }

    fn store(&mut self, var: u32, value: u32) {
        self.module.store(var, value);
    }

    fn uconst(&mut self, bits: u32) -> u32 {
        if let Some(id) = self.uints.get(&bits) {
            return *id;
        }
        let id = self.module.constant(self.uint_ty, bits);
        self.uints.insert(bits, id);
        id
    }

    fn fconst(&mut self, bits: u32) -> u32 {
        let raw = self.uconst(bits);
        self.module.with_id(124, self.float_ty, &[raw])
    }

    fn store_position(&mut self, position: u32, component: u32, value: u32) {
        let index = self.uconst(component);
        let pointer = self
            .module
            .access_chain(self.out_float, position, &[self.index0, index]);
        self.module.store(pointer, value);
    }

    fn guard(&mut self, guard: Guard) -> u32 {
        if guard.slot == 7 {
            return if guard.negate {
                self.false_id
            } else {
                self.true_id
            };
        }
        let pointer = if guard.uniform {
            self.upreds[guard.slot as usize]
        } else {
            self.preds[guard.slot as usize]
        };
        let value = self.module.load(self.bool_ty, pointer);
        if guard.negate {
            self.module.with_id(168, self.bool_ty, &[value])
        } else {
            value
        }
    }
}
