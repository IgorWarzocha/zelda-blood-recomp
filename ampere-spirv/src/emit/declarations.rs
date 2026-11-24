//! SPIR-V storage, typed stage slots and builtin declarations.
use super::*;

pub(super) fn storage(module: &mut Module, uint_ty: u32, binding: u32) -> u32 {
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

pub(super) fn image_array(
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

pub(super) fn position_var(module: &mut Module, _float_ty: u32, vec4: u32) -> u32 {
    let block = module.type_struct(&[vec4]);
    module.decorate(block, 2, &[]);
    module.member_decorate(block, 0, 11, 0);
    let pointer = module.type_pointer(3, block);
    let position = module.variable(pointer, 3);
    // Equal guest position expressions must agree across depth and colour passes.
    module.decorate(position, 18, &[]); // Invariant
    position
}

pub(super) fn declare_slot(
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
        (Slot::InstanceIndex, true, _) => {
            module.capability_raw(4427); // DrawParameters
            builtin_var(
                module, inputs, "instance", uint_ty, bool_ty, vec2, vec4, 43, 1,
            );
            builtin_var(
                module,
                inputs,
                "base_instance",
                uint_ty,
                bool_ty,
                vec2,
                vec4,
                4425,
                1,
            );
        }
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

pub(super) fn scalar_io(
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

pub(super) fn builtin_var(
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
        "base_instance" => Slot::BaseInstance,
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

pub(super) fn declare_builtin(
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
