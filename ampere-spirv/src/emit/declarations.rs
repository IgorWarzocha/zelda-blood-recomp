//! SPIR-V storage, typed stage slots and builtin declarations.
use super::*;
use rspirv2::core::operands::{BuiltIn, Capability, Decoration, Dim, StorageClass};
use rspirv2::operand::LiteralInteger;

pub(super) fn storage(module: &mut Module, uint_ty: u32, binding: u32) -> u32 {
    let array = module.type_runtime_array(uint_ty);
    module.decorate(array, Decoration::ArrayStride(LiteralInteger(4)));
    let block = module.type_struct(&[array]);
    module.decorate(block, Decoration::Block);
    module.member_decorate(block, 0, Decoration::Offset(LiteralInteger(0)));
    let pointer = module.type_pointer(StorageClass::StorageBuffer, block);
    let var = module.variable(pointer, StorageClass::StorageBuffer);
    module.decorate(var, Decoration::DescriptorSet(LiteralInteger(0)));
    module.decorate(var, Decoration::Binding(LiteralInteger(binding)));
    var
}

pub(super) fn image_array(
    module: &mut Module,
    float_ty: u32,
    dim: Dim,
    binding: u32,
    length: u32,
) -> (u32, u32, u32, u32) {
    let image = module.type_image(float_ty, dim);
    let sampled = module.type_sampled_image(image);
    let array = module.type_array(sampled, length);
    let pointer = module.type_pointer(StorageClass::UniformConstant, array);
    let var = module.variable(pointer, StorageClass::UniformConstant);
    module.decorate(var, Decoration::DescriptorSet(LiteralInteger(0)));
    module.decorate(var, Decoration::Binding(LiteralInteger(binding)));
    let element = module.type_pointer(StorageClass::UniformConstant, sampled);
    (var, element, sampled, image)
}

pub(super) fn position_var(module: &mut Module, _float_ty: u32, vec4: u32) -> u32 {
    let block = module.type_struct(&[vec4]);
    module.decorate(block, Decoration::Block);
    module.member_decorate(block, 0, Decoration::BuiltIn(BuiltIn::Position));
    let pointer = module.type_pointer(StorageClass::Output, block);
    let position = module.variable(pointer, StorageClass::Output);
    // Equal guest position expressions must agree across depth and colour passes.
    module.decorate(position, Decoration::Invariant); // Invariant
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
            module.capability(Capability::FragmentShadingRateKHR);
            let pointer = module.type_pointer(StorageClass::Output, uint_ty);
            let variable = module.variable(pointer, StorageClass::Output);
            module.decorate(
                variable,
                Decoration::BuiltIn(BuiltIn::PrimitiveShadingRateKHR),
            );
            outputs.insert(slot, variable);
        }
        (Slot::Position(_), true, Stage::Fragment) => {
            builtin_var(
                module,
                inputs,
                "frag",
                uint_ty,
                bool_ty,
                vec2,
                vec4,
                BuiltIn::FragCoord,
                4,
            );
        }
        (Slot::Position(_), false, _) => {
            if position.is_none() {
                *position = Some(position_var(module, float_ty, vec4));
            }
        }
        (Slot::PointSize, false, Stage::Vertex) => {
            outputs.entry(slot).or_insert_with(|| {
                let variable = module.variable(out_float, StorageClass::Output);
                module.decorate(variable, Decoration::BuiltIn(BuiltIn::PointSize));
                variable
            });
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
            let pointer = module.type_pointer(StorageClass::Input, scalar);
            scalar_io(
                module,
                inputs,
                slot,
                pointer,
                StorageClass::Input,
                location,
                component,
            );
            if let Some(fact) = fact
                && (fact.flat
                    || (stage == Stage::Fragment && fact.scalar != crate::interface::Scalar::Float))
            {
                module.decorate(inputs[&slot], Decoration::Flat);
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
            scalar_io(
                module,
                outputs,
                slot,
                out_float,
                StorageClass::Output,
                location,
                component,
            );
        }
        (Slot::VertexIndex, true, _) => builtin_var(
            module,
            inputs,
            "vertex",
            uint_ty,
            bool_ty,
            vec2,
            vec4,
            BuiltIn::VertexIndex,
            1,
        ),
        (Slot::InstanceIndex, true, _) => {
            module.capability(Capability::DrawParameters); // DrawParameters
            builtin_var(
                module,
                inputs,
                "instance",
                uint_ty,
                bool_ty,
                vec2,
                vec4,
                BuiltIn::InstanceIndex,
                1,
            );
            builtin_var(
                module,
                inputs,
                "base_instance",
                uint_ty,
                bool_ty,
                vec2,
                vec4,
                BuiltIn::BaseInstance,
                1,
            );
        }
        (Slot::FrontFacing, true, _) => builtin_var(
            module,
            inputs,
            "front",
            uint_ty,
            bool_ty,
            vec2,
            vec4,
            BuiltIn::FrontFacing,
            0,
        ),
        (Slot::PrimitiveId, true, _) => builtin_var(
            module,
            inputs,
            "prim",
            uint_ty,
            bool_ty,
            vec2,
            vec4,
            BuiltIn::PrimitiveId,
            1,
        ),
        (Slot::PointCoord(_), true, Stage::Fragment) => builtin_var(
            module,
            inputs,
            "point",
            uint_ty,
            bool_ty,
            vec2,
            vec4,
            BuiltIn::PointCoord,
            2,
        ),
        (Slot::FragCoord(_), true, _) => builtin_var(
            module,
            inputs,
            "frag",
            uint_ty,
            bool_ty,
            vec2,
            vec4,
            BuiltIn::FragCoord,
            4,
        ),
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
    storage: StorageClass,
    location: u8,
    component: u8,
) {
    if map.contains_key(&slot) {
        return;
    }
    let id = module.variable(pointer, storage);
    module.decorate(
        id,
        Decoration::Location(LiteralInteger(u32::from(location))),
    );
    module.decorate(
        id,
        Decoration::Component(LiteralInteger(u32::from(component))),
    );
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
    builtin: BuiltIn,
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
    let storage = StorageClass::Input;
    let pointer = module.type_pointer(storage, ty);
    let id = module.variable(pointer, storage);
    module.decorate(id, Decoration::BuiltIn(builtin));
    if name == "prim" {
        module.decorate(id, Decoration::Flat);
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
            module.capability(Capability::FragmentShadingRateKHR);
            (uint_ty, BuiltIn::ShadingRateKHR)
        }
        0 | 56 | 57 | 58 | 59 | 60 => (uint_ty, BuiltIn::SubgroupLocalInvocationId),
        19 => (bool_ty, BuiltIn::HelperInvocation),
        32 | 33 | 34 | 35 => (vec3u, BuiltIn::LocalInvocationId),
        37 | 38 | 39 => (vec3u, BuiltIn::WorkgroupId),
        _ => return,
    };
    if builtins.contains_key(&(builtin as u32)) {
        return;
    }
    let pointer = module.type_pointer(StorageClass::Input, ty);
    let var = module.variable(pointer, StorageClass::Input);
    module.decorate(var, Decoration::BuiltIn(builtin));
    if fragment && ty == uint_ty {
        module.decorate(var, Decoration::Flat);
    }
    builtins.insert(builtin as u32, var);
}
