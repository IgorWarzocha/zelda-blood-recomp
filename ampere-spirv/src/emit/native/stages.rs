//! Native stage outputs. Fragment results live in registers selected by SPH;
//! they are not generic AST attribute stores or an invented default colour.
use super::*;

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
        let pointer = module.type_pointer(3, ty);
        for component in 0..4 {
            if mask & (1 << component) == 0 {
                continue;
            }
            let variable = module.variable(pointer, 3);
            module.decorate(variable, 30, &[location as u32]);
            module.decorate(variable, 31, &[component]);
            colors.push(FragmentOutput {
                variable,
                register: register_base + component as u8,
                scalar,
            });
        }
        register_base += 4;
    }
    let component_count = guest.info.fragment_mask.count_ones() as u8;
    let depth = if guest.info.fragment_depth {
        let float = module.type_float();
        let pointer = module.type_pointer(3, float);
        let variable = module.variable(pointer, 3);
        module.decorate(variable, 11, &[22]);
        Some((variable, component_count + 1))
    } else {
        None
    };
    let sample_mask = if guest.info.fragment_sample_mask {
        let int = module.type_int(32, 1);
        let uint = module.type_int(32, 0);
        let one = module.constant(uint, 1);
        let array = module.type_array(int, one);
        let pointer = module.type_pointer(3, array);
        let variable = module.variable(pointer, 3);
        module.decorate(variable, 11, &[20]);
        Some((variable, component_count))
    } else {
        None
    };
    (colors, depth, sample_mask)
}

impl Gen {
    pub(in crate::emit) fn native_map_rate(&mut self, value: u32) -> Result<u32, Error> {
        let palette = self
            .native
            .as_ref()
            .map(|n| n.palette.clone())
            .filter(|p| p.len() == 16)
            .ok_or(Error::Control)?;
        let mask = self.uconst(15);
        let selector = self.module.with_id(199, self.uint_ty, &[value, mask]);
        let mut rate = palette[0];
        for i in 1..16 {
            let code = self.uconst(i);
            let active = self.module.with_id(170, self.bool_ty, &[selector, code]);
            rate = self
                .module
                .with_id(169, self.uint_ty, &[active, palette[i as usize], rate]);
        }
        Ok(rate)
    }
    fn native_alpha_test(&mut self) {
        // NVN compares target zero's alpha before any depth/colour export.
        let flags = self.native_root32(3);
        let mask = self.uconst(15);
        let function = self.module.with_id(199, self.uint_ty, &[flags, mask]);
        if !self.native.as_ref().unwrap().fragment_alpha {
            let never = self
                .module
                .with_id(170, self.bool_ty, &[function, self.one]);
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
        let mut accepted = self
            .module
            .with_id(170, self.bool_ty, &[function, self.zero]);
        for (native, operation) in [
            (1, None),
            (2, Some(184)),
            (3, Some(180)),
            (4, Some(188)),
            (5, Some(186)),
            (6, Some(183)),
            (7, Some(190)),
            (8, None),
        ] {
            let code = self.uconst(native);
            let selected = self.module.with_id(170, self.bool_ty, &[function, code]);
            let passes = match operation {
                Some(op) => self.module.with_id(op, self.bool_ty, &[alpha, reference]),
                None => {
                    if native == 8 {
                        self.true_id
                    } else {
                        self.false_id
                    }
                }
            };
            let passes = self.module.with_id(167, self.bool_ty, &[selected, passes]);
            accepted = self.module.with_id(166, self.bool_ty, &[accepted, passes]);
        }
        let alive = self.module.id();
        let killed = self.module.id();
        self.module.selection_merge(alive);
        self.module.branch_cond(accepted, alive, killed);
        self.module.label_id(killed);
        self.module.kill();
        self.module.label_id(alive);
    }

    pub(in crate::emit) fn native_return(&mut self) {
        if self
            .native
            .as_ref()
            .is_some_and(|n| n.stage == Stage::Fragment.native_index())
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
                let pointer = self.module.type_pointer(3, self.int_ty);
                let pointer = self.module.access_chain(pointer, variable, &[self.index0]);
                self.module.store(pointer, value);
            }
        }
        self.module.ret();
    }
}
