use std::collections::BTreeMap;

use crate::attribute::Slot;
use crate::error::Error;
use crate::ops::{Effect, Op};
use crate::spirv::Module;

struct Types {
    void_ty: u32,
    float_ty: u32,
    function_ty: u32,
    output_float: u32,
    glsl: Option<u32>,
    floats: BTreeMap<u32, u32>,
    index: [u32; 4],
}

pub(crate) fn module(ops: &[Op]) -> Result<Vec<u8>, Error> {
    let mut module = Module::new();
    module.capability_shader();
    let glsl = needs_glsl(ops).then(|| module.import_glsl());
    module.memory_model();
    let function = module.id();

    let types = declare_types(&mut module, glsl, ops);
    let position = declare_position(&mut module, &types);
    let inputs = declare_user(&mut module, &types, ops, true, None);
    let outputs = declare_user(&mut module, &types, ops, false, Some(types.output_float));
    let mut interface: Vec<u32> = inputs.values().copied().collect();
    interface.push(position);
    interface.extend(outputs.values().copied());
    module.entry(function, &interface);

    module.function(function, types.void_ty, types.function_ty);
    module.label();
    // The Maxwell translator writes gl_Position as (0, 0, 0, 1) before guest stores.
    // An unwritten W stays 1.
    for component in 0..4 {
        let value = types.floats[&if component == 3 { 0x3f80_0000 } else { 0 }];
        store_position(&mut module, &types, position, component, value);
    }
    write_body(&mut module, &types, position, &inputs, &outputs, ops)?;
    module.ret();
    module.function_end();
    Ok(module.finish())
}

fn declare_types(module: &mut Module, glsl: Option<u32>, ops: &[Op]) -> Types {
    let void_ty = module.type_void();
    let float_ty = module.type_float();
    let uint = module.type_int(32, 0);
    let function_ty = module.type_function(void_ty);
    let index = [
        module.constant(uint, 0),
        module.constant(uint, 1),
        module.constant(uint, 2),
        module.constant(uint, 3),
    ];
    let mut floats = BTreeMap::new();
    for bits in immediates(ops) {
        let id = module.constant(float_ty, bits);
        floats.insert(bits, id);
    }
    Types {
        void_ty,
        float_ty,
        function_ty,
        output_float: module.type_pointer(3, float_ty),
        glsl,
        floats,
        index,
    }
}

fn declare_position(module: &mut Module, types: &Types) -> u32 {
    let vec4 = module.type_vector(types.float_ty, 4);
    let block = module.type_struct(&[vec4]);
    module.decorate(block, 2, &[]);
    module.member_decorate(block, 0, 11, 0);
    let pointer = module.type_pointer(3, block);
    module.variable(pointer, 3)
}

fn declare_user(
    module: &mut Module,
    types: &Types,
    ops: &[Op],
    input: bool,
    pointer: Option<u32>,
) -> BTreeMap<(u8, u8), u32> {
    let slots = user_slots(ops, input);
    let mut variables = BTreeMap::new();
    if slots.is_empty() {
        return variables;
    }
    let storage = if input { 1 } else { 3 };
    let pointer = pointer.unwrap_or_else(|| module.type_pointer(storage, types.float_ty));
    for (location, component) in slots {
        let id = module.variable(pointer, storage);
        module.decorate(id, 30, &[u32::from(location)]);
        module.decorate(id, 31, &[u32::from(component)]);
        variables.insert((location, component), id);
    }
    variables
}

fn write_body(
    module: &mut Module,
    types: &Types,
    position: u32,
    inputs: &BTreeMap<(u8, u8), u32>,
    outputs: &BTreeMap<(u8, u8), u32>,
    ops: &[Op],
) -> Result<(), Error> {
    let mut regs = [None; 255];
    for op in ops {
        match op.effect {
            Effect::Nop | Effect::Exit => {}
            Effect::Mov { dest, bits } => assign(&mut regs, dest, types.floats[&bits]),
            Effect::Fmul { dest, .. } => {
                let id = multiply(module, types, &regs, op.index, &op.effect)?;
                assign(&mut regs, dest, id);
            }
            Effect::Load { dest, slot } => {
                let Slot::User {
                    location,
                    component,
                } = slot
                else {
                    return Err(Error::Attribute {
                        index: op.index,
                        address: 0x70,
                    });
                };
                let id = module.load(types.float_ty, inputs[&(location, component)]);
                assign(&mut regs, dest, id);
            }
            Effect::Store { src, slot } => {
                let value = value_of(&regs, op.index, src, types.floats[&0])?;
                match slot {
                    Slot::Position(component) => {
                        store_position(module, types, position, component, value);
                    }
                    Slot::User {
                        location,
                        component,
                    } => {
                        module.store(outputs[&(location, component)], value);
                    }
                }
            }
        }
    }
    Ok(())
}

fn multiply(
    module: &mut Module,
    types: &Types,
    regs: &[Option<u32>; 255],
    index: usize,
    effect: &Effect,
) -> Result<u32, Error> {
    let Effect::Fmul {
        src,
        factor,
        absolute,
        negate,
        saturate,
        ..
    } = *effect
    else {
        return Err(Error::Code);
    };
    let mut value = read(regs, index, src, types.floats[&0])?;
    if absolute {
        value = module.ext(types.float_ty, glsl(types)?, 4, &[value]);
    }
    if negate {
        value = module.fneg(types.float_ty, value);
    }
    value = module.fmul(types.float_ty, value, types.floats[&factor]);
    if saturate {
        value = module.ext(
            types.float_ty,
            glsl(types)?,
            43,
            &[value, types.floats[&0], types.floats[&0x3f80_0000]],
        );
    }
    Ok(value)
}

fn glsl(types: &Types) -> Result<u32, Error> {
    types.glsl.ok_or(Error::Code)
}

fn store_position(module: &mut Module, types: &Types, position: u32, component: u8, value: u32) {
    let pointer = module.access_chain(
        types.output_float,
        position,
        &[types.index[0], types.index[component as usize]],
    );
    module.store(pointer, value);
}

fn value_of(
    regs: &[Option<u32>; 255],
    index: usize,
    src: Option<u8>,
    zero: u32,
) -> Result<u32, Error> {
    match src {
        Some(register) => read(regs, index, register, zero),
        None => Ok(zero),
    }
}

fn read(regs: &[Option<u32>; 255], index: usize, register: u8, zero: u32) -> Result<u32, Error> {
    if register == 255 {
        return Ok(zero);
    }
    regs[register as usize].ok_or(Error::Register { index, register })
}

fn assign(regs: &mut [Option<u32>; 255], dest: u8, id: u32) {
    if dest != 255 {
        regs[dest as usize] = Some(id);
    }
}

fn immediates(ops: &[Op]) -> Vec<u32> {
    let mut bits = vec![0, 0x3f80_0000];
    for op in ops {
        match op.effect {
            Effect::Mov { bits: value, .. } => bits.push(value),
            Effect::Fmul { factor, .. } => bits.push(factor),
            _ => {}
        }
    }
    bits.sort_unstable();
    bits.dedup();
    bits
}

fn user_slots(ops: &[Op], input: bool) -> Vec<(u8, u8)> {
    let mut slots = Vec::new();
    for op in ops {
        let slot = match op.effect {
            Effect::Load { slot, .. } if input => Some(slot),
            Effect::Store { slot, .. } if !input => Some(slot),
            _ => None,
        };
        if let Some(Slot::User {
            location,
            component,
        }) = slot
        {
            slots.push((location, component));
        }
    }
    slots.sort_unstable();
    slots.dedup();
    slots
}

fn needs_glsl(ops: &[Op]) -> bool {
    ops.iter().any(|op| {
        matches!(
            op.effect,
            Effect::Fmul { absolute: true, .. } | Effect::Fmul { saturate: true, .. }
        )
    })
}
