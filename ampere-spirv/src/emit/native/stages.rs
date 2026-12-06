//! Native stage outputs. Fragment results live in registers selected by SPH;
//! they are not generic AST attribute stores or an invented default colour.
use super::*;
use rspirv2::core::operands::{BuiltIn, Decoration, StorageClass};
use rspirv2::operand::LiteralInteger;

type FragmentDeclarations = (Vec<FragmentOutput>, Option<(u32, u8)>, Option<(u32, u8)>);

pub(super) fn fragment_declarations(
    module: &mut Module,
    guest: &Guest,
    spec: &Specialization,
) -> FragmentDeclarations {
    if guest.stage != Stage::Fragment {
        return (Vec::new(), None, None);
    }
    let mut colors = Vec::new();
    let mut register_base = 0;
    for location in 0..8 {
        let mask = (guest.info.fragment_mask >> (location * 4)) & 15;
        if mask == 0 {
            continue;
        }
        let scalar = spec
            .fragment_outputs
            .get(location)
            .copied()
            .unwrap_or(Scalar::Float);
        let ty = match scalar {
            Scalar::Float => module.type_float(),
            Scalar::Sint => module.type_int(32, 1),
            Scalar::Uint => module.type_int(32, 0),
        };
        let pointer = module.type_pointer(StorageClass::Output, ty);
        for component in 0..4 {
            if mask & (1 << component) == 0 {
                continue;
            }
            let variable = module.variable(pointer, StorageClass::Output);
            module.decorate(
                variable,
                Decoration::Location(LiteralInteger(location as u32)),
            );
            module.decorate(variable, Decoration::Component(LiteralInteger(component)));
            colors.push(FragmentOutput {
                variable,
                register: register_base + component as u8,
                scalar,
            });
        }
        register_base += 4;
    }
    // Every active color target occupies a whole register vec4, including
    // disabled components. The sample-mask and depth slots follow those vec4s.
    let color_registers = register_base;
    let depth = if guest.info.fragment_depth {
        let float = module.type_float();
        let pointer = module.type_pointer(StorageClass::Output, float);
        let variable = module.variable(pointer, StorageClass::Output);
        module.decorate(variable, Decoration::BuiltIn(BuiltIn::FragDepth));
        Some((variable, color_registers + 1))
    } else {
        None
    };
    let sample_mask = if guest.info.fragment_sample_mask {
        let int = module.type_int(32, 1);
        let uint = module.type_int(32, 0);
        let one = module.constant(uint, 1);
        let array = module.type_array(int, one);
        let pointer = module.type_pointer(StorageClass::Output, array);
        let variable = module.variable(pointer, StorageClass::Output);
        module.decorate(variable, Decoration::BuiltIn(BuiltIn::SampleMask));
        Some((variable, color_registers))
    } else {
        None
    };
    (colors, depth, sample_mask)
}

impl Gen {
    pub(in crate::emit) fn native_map_rate(&mut self, value: u32) -> Result<u32, Error> {
        let native = self
            .native
            .as_ref()
            .filter(|n| n.writes_rate)
            .ok_or(Error::Control)?;
        let (push, pointer, ty) = (native.push, native.push64, native.uint64);
        let slot = self.uconst(RATE_PALETTE_SLOT as u32);
        let address = self
            .module
            .access_chain(pointer, push, &[self.index0, slot]);
        let palette = self.module.load(ty, address);
        let mask = self.uconst(15);
        let selector = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask);
        let two = self.uconst(2);
        let shift = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, selector, two);
        let shifted = spv_shift!(self.module, OpShiftRightLogical, ty, palette, shift);
        let low = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(shifted));
        Ok(spv_binary!(
            self.module,
            OpBitwiseAnd,
            self.uint_ty,
            low,
            mask
        ))
    }
    fn native_alpha_test(&mut self) {
        // NVN compares target zero's alpha before any depth/colour export.
        let flags = self.native_root32(3);
        let mask = self.uconst(15);
        let function = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, flags, mask);
        if !self.native.as_ref().unwrap().fragment_alpha {
            let never = spv_binary!(self.module, OpIEqual, self.bool_ty, function, self.one);
            let alive = self.module.id();
            let killed = self.module.id();
            self.module.selection_merge(alive);
            self.module.branch_cond(never, killed, alive);
            self.module.label_id(killed);
            self.module.kill();
            self.module.label_id(alive);
            return;
        }
        let reference = self.native_root32(ROOT_FAULT_WORD + 2);
        let reference = self.bitcast(self.float_ty, reference);
        let alpha = self.reg(3);
        let alpha = self.bitcast(self.float_ty, alpha);
        let mut accepted = spv_binary!(self.module, OpIEqual, self.bool_ty, function, self.zero);
        for (native, comparison) in [
            (1, 0),
            (2, 1),
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 13),
            (7, 6),
            (8, 15),
        ] {
            let code = self.uconst(native);
            let selected = spv_binary!(self.module, OpIEqual, self.bool_ty, function, code);
            let passes = self.float_comparison_values(comparison, alpha, reference);
            let passes = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, selected, passes);
            accepted = spv_binary!(self.module, OpLogicalOr, self.bool_ty, accepted, passes);
        }
        let alive = self.module.id();
        let killed = self.module.id();
        self.module.selection_merge(alive);
        self.module.branch_cond(accepted, alive, killed);
        self.module.label_id(killed);
        self.module.kill();
        self.module.label_id(alive);
    }

    /// Wrap `main`'s body in a single-iteration structured loop whose merge
    /// block owns the one shared `native_return_inline()` epilogue, preventing
    /// RADV from duplicating fault-flush atomics and fragment exports at every
    /// `Node::Exit`.
    pub(in crate::emit) fn open_return_epilogue(&mut self) -> Option<(u32, u32, u32)> {
        if self.native.is_none()
            || (self.native_fault_latch().is_none() && self.stage != Stage::Fragment)
        {
            return None;
        }
        let header = self.module.id();
        let body = self.module.id();
        let continued = self.module.id();
        let epilogue = self.module.id();
        self.module.branch(header);
        self.module.label_id(header);
        self.module.loop_merge(epilogue, continued);
        self.module.branch(body);
        self.module.label_id(body);
        self.return_epilogue = Some(epilogue);
        Some((header, continued, epilogue))
    }

    pub(in crate::emit) fn close_return_epilogue(&mut self, epilogue: Option<(u32, u32, u32)>) {
        let Some((header, continued, merge)) = epilogue else {
            return;
        };
        self.return_epilogue = None;
        self.module.label_id(continued);
        self.module.branch(header);
        self.module.label_id(merge);
        self.native_return_inline();
    }

    pub(in crate::emit) fn native_return(&mut self) {
        if self.loop_depth == 0
            && let Some(epilogue) = self.return_epilogue
        {
            self.module.branch(epilogue);
            return;
        }
        self.native_return_inline();
    }

    fn native_return_inline(&mut self) {
        // Flush any latched fault before alpha test (which may OpKill) or return.
        self.native_fault_flush();
        if self
            .native
            .as_ref()
            .is_some_and(|n| n.stage == Stage::Fragment.native_index() && n.alpha_test)
        {
            self.native_alpha_test();
        }
        if let Some(native) = &self.native {
            let colors = native.fragment_outputs.clone();
            let depth = native.fragment_depth;
            let sample_mask = native.fragment_mask;
            for color in colors {
                let value = self.reg(color.register);
                let value = match color.scalar {
                    Scalar::Float => self.bitcast(self.float_ty, value),
                    Scalar::Sint => self.bitcast(self.int_ty, value),
                    Scalar::Uint => value,
                };
                self.module.store(color.variable, value);
            }
            if let Some((variable, register)) = depth {
                let value = self.reg(register);
                let value = self.bitcast(self.float_ty, value);
                self.module.store(variable, value);
            }
            if let Some((variable, register)) = sample_mask {
                let value = self.reg(register);
                let value = self.bitcast(self.int_ty, value);
                let pointer = self.module.type_pointer(StorageClass::Output, self.int_ty);
                let pointer = self.module.access_chain(pointer, variable, &[self.index0]);
                self.module.store(pointer, value);
            }
        }
        self.module.ret();
    }
}
