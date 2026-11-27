//! Native shader function and register-state construction.
use super::*;
use rspirv2::core::operands::{BuiltIn, Capability, Decoration, Dim, StorageClass};

impl Gen {
    pub(super) fn prepare(
        module: &mut Module,
        glsl: u32,
        guest: &Guest,
        prepared: &crate::source::Prepared,
        specialization: Option<&crate::interface::Specialization>,
        vulkan_memory_model: bool,
    ) -> Result<Self, Error> {
        let insts = &prepared.instructions;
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
        let fn_uint = module.type_pointer(StorageClass::Function, uint_ty);
        let fn_bool = module.type_pointer(StorageClass::Function, bool_ty);
        let sb_uint = module.type_pointer(StorageClass::StorageBuffer, uint_ty);
        let in_float = module.type_pointer(StorageClass::Input, float_ty);
        let out_float = module.type_pointer(StorageClass::Output, float_ty);
        let true_id = module.const_true(bool_ty);
        let false_id = module.const_false(bool_ty);
        let zero = module.constant(uint_ty, 0);
        let one = module.constant(uint_ty, 1);
        let index0 = zero;
        let length = module.constant(uint_ty, 4096);
        let native = specialization
            .map(|spec| {
                native::State::declare(module, guest, insts, &prepared.analysis, spec, uint_ty)
            })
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
            vec![
                (1u8, Dim::Dim2D, 2u32),
                (2, Dim::Dim3D, 3),
                (3, Dim::Cube, 4),
            ]
        } {
            images.insert(key, image_array(module, float_ty, dim, binding, length));
        }
        let mut inputs = BTreeMap::new();
        let mut outputs = BTreeMap::new();
        let mut builtins = BTreeMap::new();
        if native.is_some() && guest.stage == Stage::Vertex {
            module.capability(Capability::DrawParameters); // DrawParameters
            builtin_var(
                module,
                &mut inputs,
                "base_instance",
                uint_ty,
                bool_ty,
                vec2,
                vec4,
                BuiltIn::BaseInstance,
                1,
            );
        }
        if native.is_some()
            && guest.stage == Stage::Compute
            && prepared
                .analysis
                .constants
                .iter()
                .any(|usage| usage.bank == 0)
        {
            // Input uvec3, BuiltIn NumWorkgroups (SPIR-V 24).
            // The entry point already retains every declared builtin variable.
            let pointer = module.type_pointer(StorageClass::Input, vec3u);
            let var = module.variable(pointer, StorageClass::Input);
            module.decorate(var, Decoration::BuiltIn(BuiltIn::NumWorkgroups));
            builtins.insert(24, var);
        }
        if specialization.is_some_and(|spec| spec.fault_capture) {
            if guest.stage == Stage::Fragment {
                declare_builtin(module, &mut builtins, uint_ty, vec3u, bool_ty, 19, true);
                for (name, builtin, width) in [
                    ("frag", BuiltIn::FragCoord, 4),
                    ("front", BuiltIn::FrontFacing, 0),
                ] {
                    builtin_var(
                        module,
                        &mut inputs,
                        name,
                        uint_ty,
                        bool_ty,
                        vec2,
                        vec4,
                        builtin,
                        width,
                    );
                }
            } else {
                for id in [33, 37] {
                    declare_builtin(module, &mut builtins, uint_ty, vec3u, bool_ty, id, false);
                }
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
        }
        let _ = (vec2, vec3f, int_ty);
        let (shared_load_barrier, shared_branch_barrier) = prepared.shared_barriers.clone();
        if guest.stage == Stage::Vertex && position.is_none() {
            position = Some(position_var(module, float_ty, vec4));
        }
        let entry_end = prepared
            .dispatch
            .steps
            .first()
            .map(|step| step.body_end)
            .unwrap_or(0);
        let varying_defaults = Self::varying_defaults(
            module,
            &mut outputs,
            out_float,
            insts,
            guest.stage,
            entry_end,
        );
        let mut generator = Self {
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
            cbuf,
            memory,
            local,
            images,
            inputs,
            input_types,
            outputs,
            builtins,
            position,
            varying_defaults,
            out_float,
            in_float,
            zero,
            one,
            index0,
            stage: guest.stage,
            fragment_interpolation: guest.fragment_interpolation,
            native,
            fma_rtz_helper: None,
            shared_load_barrier,
            shared_branch_barrier,
            guard_region: None,
            fragment_uniform_entry: false,
            vulkan_memory_model,
        };
        generator.configure_interpolation(insts);
        Ok(generator)
    }

    pub(super) fn open_function(&mut self, function: u32, guest: &Guest) {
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
        if guest.stage == Stage::Vertex
            && let Some(position) = self.position
        {
            for component in 0u32..4 {
                let bits = if component == 3 { 0x3f80_0000 } else { 0 };
                let value = self.fconst(bits);
                self.store_position(position, component, value);
            }
        }
        for (variable, component) in self.varying_defaults.clone() {
            let bits = if component == 3 { 0x3f80_0000 } else { 0 };
            let value = self.fconst(bits);
            self.module.store(variable, value);
        }
    }
}
