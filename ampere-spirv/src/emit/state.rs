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
                Inst::Ipa { address, index, .. } => {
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
                        address,
                        guest.stage,
                        true,
                        specialization,
                    )?;
                    if index.is_some() && guest.stage == Stage::Fragment {
                        for (loc, &modes) in guest.fragment_interpolation.iter().enumerate() {
                            for comp in 0..4u32 {
                                if (modes >> (comp * 2)) & 3 == 0 {
                                    continue;
                                }
                                let slot_addr = 0x80 + (loc as u32) * 16 + comp * 4;
                                if slot_addr >= address {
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
                                        slot_addr,
                                        guest.stage,
                                        true,
                                        specialization,
                                    )?;
                                }
                            }
                        }
                    }
                }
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
        let used = UsedRegisters::scan(
            guest,
            insts,
            native.as_ref(),
            specialization.is_some_and(|spec| spec.fault_capture),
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
            // Encode used-slot bitmasks as 1/0 until `open_function` allocates
            // `OpVariable` IDs exclusively for referenced registers/predicates.
            regs: used.regs.into_iter().map(u32::from).collect(),
            preds: used.preds.into_iter().map(u32::from).collect(),
            upreds: used.upreds.into_iter().map(u32::from).collect(),
            urs: used.urs.into_iter().map(u32::from).collect(),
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
            return_epilogue: None,
            loop_depth: 0,
        };
        generator.configure_interpolation(insts);
        Ok(generator)
    }

    pub(super) fn open_function(&mut self, function: u32, guest: &Guest) {
        self.module
            .function(function, self.void_ty, self.function_ty);
        self.module.label();
        for slot in &mut self.regs {
            if *slot != 0 {
                *slot = self.module.fn_var(self.fn_uint);
            }
        }
        for slot in &mut self.preds {
            if *slot != 0 {
                *slot = self.module.fn_var(self.fn_bool);
            }
        }
        for slot in &mut self.upreds {
            if *slot != 0 {
                *slot = self.module.fn_var(self.fn_bool);
            }
        }
        for slot in &mut self.urs {
            if *slot != 0 {
                *slot = self.module.fn_var(self.fn_uint);
            }
        }
        self.pc = self.module.fn_var(self.fn_uint);
        if let Some(native) = &mut self.native {
            native.function_variables(&mut self.module, self.uint_ty);
        }
        self.native_fault_latch_declare();
        for reg in self.regs.clone() {
            if reg != 0 {
                self.store(reg, self.zero);
            }
        }
        for ur in self.urs.clone() {
            if ur != 0 {
                self.store(ur, self.zero);
            }
        }
        for pred in self.preds.clone() {
            if pred != 0 {
                self.store(pred, self.false_id);
            }
        }
        for pred in self.upreds.clone() {
            if pred != 0 {
                self.store(pred, self.false_id);
            }
        }
        self.store(self.pc, self.zero);
        self.native_fault_latch_init();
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

/// Exact pre-scan of referenced guest registers and predicates so entry only
/// declares and zero-initializes the slots this shader actually touches.
struct UsedRegisters {
    regs: [bool; 255],
    preds: [bool; 7],
    upreds: [bool; 7],
    urs: [bool; 64],
}

impl UsedRegisters {
    fn scan(
        guest: &Guest,
        insts: &[Inst],
        native: Option<&native::State>,
        fault_capture: bool,
    ) -> Self {
        let mut used = Self {
            regs: [false; 255],
            preds: [false; 7],
            upreds: [false; 7],
            urs: [false; 64],
        };
        if let Some(n) = native {
            for output in &n.fragment_outputs {
                used.reg(u32::from(output.register));
            }
            if let Some((_, register)) = n.fragment_depth {
                used.reg(u32::from(register));
            }
            if let Some((_, register)) = n.fragment_mask {
                used.reg(u32::from(register));
            }
            if n.fragment_alpha && n.alpha_test {
                used.reg(3);
            }
        }
        if fault_capture {
            for r in 0..crate::interface::FAULT_CAPTURE_GPRS {
                used.reg(r as u32);
            }
            for u in 0..crate::interface::FAULT_CAPTURE_URS {
                used.ur(u as u32);
            }
            used.preds = [true; 7];
            used.upreds = [true; 7];
        }
        let vertex_stage = native.is_some_and(|n| n.vertex_stage.is_some());
        for (index, &inst) in insts.iter().enumerate() {
            used.scan_inst(guest, index, inst, vertex_stage);
        }
        used
    }

    fn mark_all(&mut self) {
        self.regs = [true; 255];
        self.preds = [true; 7];
        self.upreds = [true; 7];
        for u in 0..63 {
            self.urs[u] = true;
        }
    }

    fn reg(&mut self, index: u32) {
        if let Some(slot) = self.regs.get_mut(index as usize) {
            *slot = true;
        }
    }

    fn reg_span(&mut self, base: u32, count: u32) {
        if base < 255 {
            for i in 0..count {
                self.reg(base.saturating_add(i));
            }
        }
    }

    fn ur(&mut self, index: u32) {
        if index < 63 {
            self.urs[index as usize] = true;
        }
    }

    fn ur_span(&mut self, base: u32, count: u32) {
        if base < 63 {
            for i in 0..count {
                self.ur(base.saturating_add(i));
            }
        }
    }

    fn pred(&mut self, slot: u32, uniform: bool) {
        if slot < 7 {
            if uniform {
                self.upreds[slot as usize] = true;
            } else {
                self.preds[slot as usize] = true;
            }
        }
    }

    fn guard(&mut self, guard: Guard) {
        self.pred(u32::from(guard.slot), guard.uniform);
    }

    fn operand(&mut self, operand: Operand) {
        match operand.val {
            Val::Reg(reg) => self.reg(u32::from(reg)),
            Val::Ur(reg) => self.ur(u32::from(reg)),
            Val::Imm(_) | Val::CBuf { .. } => {}
        }
    }

    fn dest(&mut self, dest: Dest) {
        match dest {
            Dest::Reg(reg) => self.reg(u32::from(reg)),
            Dest::Ur(reg) => self.ur(u32::from(reg)),
        }
    }

    fn reg_or_ur(&mut self, index: u32, uniform: bool) {
        if uniform {
            self.ur(index);
        } else {
            self.reg(index);
        }
    }

    fn reg_or_ur_span(&mut self, base: u32, count: u32, uniform: bool) {
        if uniform {
            self.ur_span(base, count);
        } else {
            self.reg_span(base, count);
        }
    }

    fn scan_inst(&mut self, guest: &Guest, index: usize, inst: Inst, vertex_stage: bool) {
        match inst {
            Inst::Nop | Inst::Barrier => {}
            Inst::ZeroRegs { dest, count, guard } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), u32::from(count));
            }
            Inst::Exit { guard, condition } => {
                self.guard(guard);
                self.guard(condition);
            }
            Inst::Kill { guard } => self.guard(guard),
            Inst::Branch { guard, .. } => {
                self.guard(guard.execution);
                self.guard(guard.condition);
            }
            Inst::Indirect {
                reg,
                uniform,
                guard,
            } => {
                self.guard(guard);
                self.reg_or_ur(u32::from(reg), uniform);
            }
            Inst::Alu {
                dest,
                op,
                a,
                b,
                c,
                guard,
                ..
            } => {
                self.guard(guard);
                self.dest(dest);
                self.operand(a);
                self.operand(b);
                self.operand(c);
                match op {
                    Alu::IMnmx { select, .. } => self.guard(select),
                    Alu::FloatSet { input, .. } => self.guard(input),
                    _ => {}
                }
            }
            Inst::SetPred {
                dest,
                second,
                uniform,
                a,
                b,
                input,
                ex,
                guard,
                ..
            } => {
                self.guard(guard);
                self.pred(u32::from(dest), uniform);
                self.pred(u32::from(second), uniform);
                self.operand(a);
                self.operand(b);
                self.guard(input);
                if let Some(ex) = ex {
                    self.guard(ex);
                }
            }
            Inst::Sel {
                dest,
                cond,
                a,
                b,
                guard,
                ..
            } => {
                self.guard(guard);
                self.dest(dest);
                self.guard(cond);
                self.operand(a);
                self.operand(b);
            }
            Inst::Mem {
                data,
                addr,
                words,
                guard,
                ..
            }
            | Inst::Local {
                data,
                addr,
                words,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(data), u32::from(words));
                self.reg(u32::from(addr));
            }
            Inst::Tex {
                dest,
                index_reg,
                regs,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), 4);
                if let Some(reg) = index_reg {
                    self.reg(u32::from(reg));
                }
                for reg in regs {
                    self.reg(u32::from(reg));
                }
            }
            Inst::Ipa {
                dest, index, guard, ..
            } => {
                self.guard(guard);
                self.reg(u32::from(dest));
                if let Some((reg, uniform)) = index {
                    self.reg_or_ur(u32::from(reg), uniform);
                }
            }
            Inst::AttrLoad {
                dest, count, guard, ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), u32::from(count));
                if vertex_stage && let Some(&word) = guest.words.get(index) {
                    self.reg(word.bits(32, 8));
                    self.reg_span(word.bits(16, 8), word.bits(74, 2) + 1);
                }
            }
            Inst::AttrStore {
                src, count, guard, ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(src), u32::from(count));
                if vertex_stage && let Some(&word) = guest.words.get(index) {
                    self.reg_span(word.bits(32, 8), word.bits(74, 2) + 1);
                }
            }
            Inst::Special { dest, guard, .. } => {
                self.guard(guard);
                self.dest(dest);
            }
            Inst::Plop {
                dest,
                sources,
                guard,
                ..
            } => {
                self.guard(guard);
                self.pred(u32::from(dest), false);
                for source in sources {
                    self.guard(source);
                }
            }
            Inst::Ldc {
                dest,
                addr,
                words,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), u32::from(words));
                self.reg(u32::from(addr));
            }
            Inst::Swz {
                dest, a, b, guard, ..
            } => {
                self.guard(guard);
                self.reg(u32::from(dest));
                self.reg(u32::from(a));
                self.reg(u32::from(b));
            }
            Inst::Prmt {
                dest,
                a,
                c,
                uniform,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_or_ur(u32::from(dest), uniform);
                self.reg_or_ur(u32::from(a), uniform);
                self.reg_or_ur(u32::from(c), uniform);
            }
            Inst::TexSize { dest, guard, .. } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), 4);
            }
            Inst::Shuffle {
                dest,
                src,
                lane_reg,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg(u32::from(dest));
                self.reg(u32::from(src));
                if let Some(reg) = lane_reg {
                    self.reg(u32::from(reg));
                }
            }
            Inst::Gather {
                dest, x, y, guard, ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), 4);
                self.reg(u32::from(x));
                self.reg(u32::from(y));
            }
            Inst::QueryLod {
                dest,
                coords,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), 2);
                for reg in coords {
                    self.reg(u32::from(reg));
                }
            }
            Inst::TexGrad {
                dest,
                coords,
                deriv,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), 4);
                for reg in coords {
                    self.reg(u32::from(reg));
                }
                self.reg_span(u32::from(deriv), 4);
            }
            Inst::Fetch {
                dest,
                coords,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_span(u32::from(dest), 4);
                for reg in coords {
                    self.reg(u32::from(reg));
                }
            }
            Inst::R2p {
                src, mask, guard, ..
            } => {
                self.guard(guard);
                self.reg(u32::from(src));
                for bit in 0..7 {
                    if mask & (1 << bit) != 0 {
                        self.pred(bit, false);
                    }
                }
            }
            Inst::P2r {
                dest,
                src,
                mask,
                uniform,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg_or_ur(u32::from(dest), uniform);
                self.reg(u32::from(src));
                for bit in 0..7 {
                    if mask & (1 << bit) != 0 {
                        self.pred(bit, uniform);
                    }
                }
            }
            Inst::Vote {
                dest, pred, guard, ..
            } => {
                self.guard(guard);
                self.dest(dest);
                self.guard(pred);
            }
            Inst::CBufLoad {
                dest,
                words,
                index,
                guard,
                ..
            } => {
                self.guard(guard);
                self.ur_span(u32::from(dest), u32::from(words));
                if let Some(reg) = index {
                    self.reg(u32::from(reg));
                }
            }
            Inst::Atom {
                dest,
                data,
                addr,
                guard,
                ..
            } => {
                self.guard(guard);
                self.reg(u32::from(dest));
                self.reg(u32::from(data));
                self.reg(u32::from(addr));
            }
            Inst::Match { src, pred, guard } => {
                self.guard(guard);
                self.reg(u32::from(src));
                self.pred(u32::from(pred), false);
            }
            Inst::Transpose { dest, src, guard } => {
                self.guard(guard);
                self.reg(u32::from(dest));
                self.reg(u32::from(src));
            }
            Inst::Native { word, guard } => {
                self.guard(guard);
                self.scan_native(word, index as u32 * 16);
            }
        }
    }

    fn scan_native(&mut self, word: crate::instruction::Word, site: u32) {
        let op = word.opcode();
        match op {
            // LEA / ULEA
            0x211 | 0x811 | 0xa11 | 0xc11 | 0x291 | 0x891 => {
                let uniform = matches!(op, 0x291 | 0x891);
                let immediate = matches!(op, 0x811 | 0x891);
                let high = word.bits(80, 1) != 0;
                let extended = word.bits(74, 1) != 0;
                self.reg_or_ur(word.bits(16, 8), uniform);
                self.reg_or_ur(word.bits(24, 8), uniform);
                if !immediate && op != 0xa11 {
                    self.reg_or_ur(word.bits(32, 8), uniform || op == 0xc11);
                }
                if high && word.bits(73, 1) == 0 {
                    self.reg_or_ur(word.bits(64, 8), uniform);
                }
                self.pred(word.bits(81, 3), uniform);
                if extended {
                    self.pred(word.bits(87, 3), uniform);
                }
            }
            // IMAD / UIMAD
            0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x2a4 | 0x4a4 | 0x8a4
            | 0x225 | 0x227 | 0x625 | 0x825 | 0x827 | 0xa27 | 0x2a5 | 0x8a5 => {
                let uniform = matches!(op, 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5 | 0x8a5);
                let wide = matches!(op, 0x225 | 0x625 | 0x825 | 0x2a5 | 0x8a5);
                let high = matches!(op, 0x227 | 0x827 | 0xa27);
                let pair = wide || high;
                self.reg_or_ur_span(word.bits(16, 8), if wide { 2 } else { 1 }, uniform);
                self.reg_or_ur(word.bits(24, 8), uniform);
                if uniform {
                    if !matches!(op, 0x8a4 | 0x8a5) {
                        self.ur(word.bits(if op == 0x4a4 { 64 } else { 32 }, 8));
                    }
                    if op != 0x4a4 {
                        self.ur_span(word.bits(64, 8), if pair { 2 } else { 1 });
                    }
                } else if op == 0x625 {
                    self.reg(word.bits(64, 8));
                } else {
                    if let Ok(b) = crate::decode::source(word, 1, false) {
                        self.operand(b);
                    }
                    if let Ok(c) = crate::decode::source(word, 2, false) {
                        self.operand(c);
                    }
                    if pair {
                        self.reg_span(word.bits(64, 8), 2);
                    }
                }
                self.pred(word.bits(81, 3), uniform);
                if word.bits(74, 1) != 0 {
                    self.pred(word.bits(87, 3), uniform);
                }
            }
            // LDGSTS
            0xfae => {
                self.reg(word.bits(16, 8));
                self.reg_span(word.bits(24, 8), 2);
                self.pred(word.bits(87, 3), false);
            }
            // FMNMX
            0x209 | 0x809 | 0xa09 | 0xc09 => {
                self.reg(word.bits(16, 8));
                if let Ok(a) = crate::decode::source(word, 0, true) {
                    self.operand(a);
                }
                if let Ok(b) = crate::decode::source(word, 1, true) {
                    self.operand(b);
                }
                self.pred(word.bits(87, 3), false);
            }
            // SHF / USHF
            0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x899 | 0x299 | 0x499 => {
                let uniform = matches!(op, 0x899 | 0x299 | 0x499);
                if uniform {
                    self.ur(word.bits(16, 6));
                    self.ur(word.bits(24, 6));
                    if op != 0x499 {
                        self.ur(word.bits(64, 6));
                    }
                    if op != 0x899 {
                        self.ur(word.bits(if op == 0x499 { 64 } else { 32 }, 6));
                    }
                } else {
                    self.reg(word.bits(16, 8));
                    self.reg(word.bits(24, 8));
                    if let Ok(h) = crate::decode::source(word, 2, false) {
                        self.operand(h);
                    }
                    if let Ok(a) = crate::decode::source(word, 1, false) {
                        self.operand(a);
                    }
                }
            }
            // LDC / ULDC
            0xb82 | 0xab9 | 0xabb => {
                let uniform = op != 0xb82;
                let indexed = op != 0xab9;
                let components = if word.bits(73, 3) == 5 { 2 } else { 1 };
                self.reg_or_ur_span(word.bits(16, 8), components, uniform);
                if indexed {
                    if uniform {
                        self.ur(word.bits(24, 6));
                    } else {
                        self.reg(word.bits(24, 8));
                    }
                }
            }
            // EMIT / CUT / Barriers / Fences
            0x324 | 0x924 | 0x992 | 0x9ab | 0xb1d | 0x91a | 0x9af => {}
            // IADD3 / UIADD3
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 => {
                let uniform = matches!(op, 0x290 | 0x890);
                if uniform {
                    self.ur(word.bits(16, 6));
                    self.ur(word.bits(24, 6));
                    self.ur(word.bits(64, 6));
                    if op == 0x290 {
                        self.ur(word.bits(32, 6));
                    }
                } else {
                    self.reg(word.bits(16, 8));
                    self.reg(word.bits(24, 8));
                    self.reg(word.bits(64, 8));
                    if op == 0xc10 {
                        self.ur(word.bits(32, 6));
                    } else if op == 0x210 {
                        self.reg(word.bits(32, 8));
                    }
                }
                self.pred(word.bits(81, 3), uniform);
                self.pred(word.bits(84, 3), uniform);
                if word.bits(74, 1) != 0 {
                    self.pred(word.bits(87, 3), uniform);
                    self.pred(word.bits(77, 3), uniform);
                }
            }
            // LOP3 / ULOP3
            0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 => {
                let uniform = matches!(op, 0x292 | 0x892);
                if uniform {
                    self.ur(word.bits(16, 6));
                    self.ur(word.bits(24, 6));
                    self.ur(word.bits(64, 6));
                    if op == 0x292 {
                        self.ur(word.bits(32, 6));
                    }
                } else {
                    self.reg(word.bits(16, 8));
                    self.reg(word.bits(24, 8));
                    self.reg(word.bits(64, 8));
                    if op == 0xc12 {
                        self.ur(word.bits(32, 6));
                    } else if op == 0x212 {
                        self.reg(word.bits(32, 8));
                    }
                }
                self.pred(word.bits(81, 3), uniform);
            }
            // PLOP3 / UPLOP3
            0x81c | 0x89c => {
                let uniform = op == 0x89c;
                self.pred(word.bits(87, 3), uniform);
                self.pred(word.bits(77, 3), uniform);
                self.pred(word.bits(68, 3), uniform || word.bits(67, 1) != 0);
                self.pred(word.bits(81, 3), uniform);
                self.pred(word.bits(84, 3), uniform);
            }
            // LDG / STG
            0x381 | 0x981 | 0x386 | 0x986 => {
                let store = matches!(op, 0x386 | 0x986);
                let uniform = matches!(op, 0x981 | 0x986);
                let descriptor = uniform && word.bits(76, 1) != 0;
                let register64 = word.bits(if uniform { 90 } else { 72 }, 1) != 0;
                let uniform64 = uniform && !descriptor && word.bits(72, 1) != 0;
                let kind = word.bits(73, 3);
                let words = if kind < 4 { 1 } else { 1 << (kind - 4) };
                self.reg_span(word.bits(if store { 32 } else { 16 }, 8), words);
                self.reg_span(word.bits(24, 8), if register64 { 2 } else { 1 });
                if uniform && !descriptor {
                    self.ur_span(
                        word.bits(if store { 64 } else { 32 }, 6),
                        if uniform64 { 2 } else { 1 },
                    );
                }
            }
            // ATOM / RED / ATOMS
            0x98e | 0x9a8 | 0x3a8 | 0x3a9 | 0xf8c | 0x38c | 0x38d => {
                let shared = matches!(op, 0x38c | 0x38d | 0xf8c);
                let compare_exchange = matches!(op, 0x3a9 | 0x38d);
                let reduction = op == 0x98e;
                let increment = op == 0xf8c;
                let kind = if increment { 0 } else { word.bits(73, 3) };
                let wide = matches!(kind, 2 | 5);
                let width = if wide { 2 } else { 1 };
                let uniform =
                    op == 0x9a8 || (reduction && word.bits(24, 8) == 255 && word.bits(91, 1) != 0);
                let extended = !shared && word.bits(72, 1) != 0;
                if uniform {
                    self.ur_span(word.bits(64, 6), if extended { 2 } else { 1 });
                } else {
                    self.reg_span(word.bits(24, 8), if extended { 2 } else { 1 });
                }
                if !increment {
                    self.reg_span(word.bits(32, 8), width);
                }
                if compare_exchange {
                    self.reg_span(word.bits(64, 8), width);
                }
                if !reduction {
                    self.reg_span(word.bits(16, 8), width);
                }
            }
            // LDSM
            0x83b => {
                let count = 1 << word.bits(72, 2);
                self.reg_span(word.bits(16, 8), count);
                self.reg(word.bits(24, 8));
                if word.bits(91, 1) != 0 {
                    self.ur(word.bits(32, 6));
                }
            }
            // ISBE / Vertex buffer
            0x923 | 0x927 => {
                self.reg(word.bits(16, 8));
                self.reg(word.bits(24, 8));
                self.reg(word.bits(32, 8));
            }
            // Sampled texture operations
            0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c => {
                if let Some(use_) = crate::analysis::image_use(word, site) {
                    if let crate::interface::ImageHandle::Register { index, uniform } = use_.handle
                    {
                        self.reg_or_ur(u32::from(index), uniform);
                    }
                }
                for dest in crate::texture::destinations(word, 4) {
                    self.reg(u32::from(dest));
                }
                let operands = crate::texture::operands(word);
                for reg in operands.coordinates {
                    self.reg(u32::from(reg));
                }
                for opt in [
                    operands.reference,
                    operands.lod,
                    operands.offset,
                    operands.handle,
                ] {
                    if let Some(reg) = opt {
                        self.reg(u32::from(reg));
                    }
                }
                let a = word.bits(24, 8);
                let b = word.bits(32, 8);
                match op {
                    0xb69 | 0xf69 => {
                        self.reg_span(a, 3);
                        self.reg_span(b, 4);
                    }
                    0xb6c | 0xf6c => {
                        self.reg_span(a, 3);
                        self.reg_span(b, 4);
                    }
                    0xb63 | 0xf63 | 0x36a => {
                        self.reg_span(a, 3);
                        self.reg_span(b, 3);
                    }
                    _ => {}
                }
            }
            // Image fetch / query / storage-image load, store, atomic
            0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370 | 0xb97 | 0xb9b | 0x593 | 0x59f => {
                if let Some(use_) = crate::analysis::image_use(word, site) {
                    if let crate::interface::ImageHandle::Register { index, uniform } = use_.handle
                    {
                        self.reg_or_ur(u32::from(index), uniform);
                    }
                }
                for dest in crate::texture::destinations(word, 4) {
                    self.reg(u32::from(dest));
                }
                self.reg_span(word.bits(16, 8), 4);
                self.reg_span(word.bits(24, 8), 4);
                self.reg_span(word.bits(32, 8), 4);
            }
            // LDL / STL / LDS / STS
            0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988 => {
                let store = !matches!(op, 0x983 | 0x984);
                let kind = word.bits(73, 3);
                let components = if kind < 4 { 1 } else { 1 << (kind - 4) };
                self.reg_span(word.bits(if store { 32 } else { 16 }, 8), components);
                self.reg(word.bits(24, 8));
                if word.bits(91, 1) != 0 {
                    self.ur(word.bits(if store { 64 } else { 32 }, 6));
                }
            }
            // HADD2
            0x230 | 0x430 | 0x630 => {
                self.reg(word.bits(16, 8));
                if let Ok(a) = crate::decode::half_source(word, 0) {
                    self.operand(a.value);
                }
                let which = if op == 0x230 { 1 } else { 2 };
                if let Ok(b) = crate::decode::half_source(word, which) {
                    self.operand(b.value);
                }
            }
            // HSETP2
            0x234 | 0x434 | 0x634 => {
                if let Ok(a) = crate::decode::half_source(word, 0) {
                    self.operand(a.value);
                }
                if op == 0x234
                    && let Ok(b) = crate::decode::half_source(word, 1)
                {
                    self.operand(b.value);
                }
                self.pred(word.bits(87, 3), false);
                self.pred(word.bits(81, 3), false);
                self.pred(word.bits(84, 3), false);
            }
            // HFMA2
            0x231 | 0x431 | 0x631 | 0x831 | 0xa31 => {
                self.reg(word.bits(16, 8));
                for which in 0..3 {
                    if let Ok(src) = crate::decode::half_source(word, which) {
                        self.operand(src.value);
                    }
                }
                if word.bits(79, 1) != 0 {
                    self.pred(word.bits(87, 3), false);
                }
            }
            // HMUL2
            0x232 | 0x832 | 0xa32 => {
                self.reg(word.bits(16, 8));
                for which in 0..2 {
                    if let Ok(src) = crate::decode::half_source(word, which) {
                        self.operand(src.value);
                    }
                }
            }
            // HMMA
            0x23c => {
                self.reg_span(word.bits(16, 8), 2);
                self.reg_span(word.bits(24, 8), 4);
                self.reg_span(word.bits(32, 8), 2);
                self.reg_span(word.bits(64, 8), 2);
            }
            // HMNMX2
            0x240 | 0x840 => {
                self.reg(word.bits(16, 8));
                for which in 0..2 {
                    if let Ok(src) = crate::decode::half_source(word, which) {
                        self.operand(src.value);
                    }
                }
                self.pred(word.bits(87, 3), false);
            }
            // VOTE / UVOTE
            0x806 | 0x886 => {
                let uniform = op == 0x886;
                self.pred(word.bits(87, 3), false);
                self.reg_or_ur(word.bits(16, 8), uniform);
                self.pred(word.bits(81, 3), uniform);
            }
            // SHFL
            0x589 | 0x989 | 0xf89 => {
                self.reg(word.bits(16, 8));
                self.reg(word.bits(24, 8));
                if op == 0x589 {
                    self.reg(word.bits(32, 8));
                }
                if op == 0x989 {
                    self.reg(word.bits(64, 8));
                }
                self.pred(word.bits(81, 3), false);
            }
            // MATCH
            0x3a1 => {
                self.reg_span(word.bits(24, 8), if word.bits(73, 1) != 0 { 2 } else { 1 });
                self.pred(word.bits(81, 3), false);
            }
            // REDUX / R2UR
            0x3c4 | 0x3c2 => {
                self.ur(word.bits(16, 8));
                self.reg(word.bits(24, 8));
            }
            // MOVM transpose
            0x23a => {
                self.reg(word.bits(16, 8));
                self.reg(word.bits(24, 8));
            }
            // Defensive fallback for any unknown native opcode.
            _ => self.mark_all(),
        }
    }
}
