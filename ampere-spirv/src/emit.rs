//! Native module orchestration and owned SPIR-V emission state.
use std::collections::{BTreeMap, BTreeSet};

use crate::attribute::{self, Slot};
use crate::blocks::Term;
use crate::decode::{Alu, Cmp, Dest, Guard, Inst, Operand, Val};
use crate::error::Error;
use crate::program::{Guest, Stage};
use crate::spirv::Module;
mod alu;
mod attributes;
mod collectives;
mod comparison;
mod constants;
mod control;
mod conversions;
mod declarations;
mod flow;
mod half;
mod instructions;
mod interpolation;
mod memory;
mod native;
mod predication;
mod registers;
mod source_flow;
mod state;
pub(crate) use source_flow::SourceFlow;
mod textures;
use declarations::*;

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
    fragment_interpolation: [u8; 32],
    out_float: u32,
    in_float: u32,
    zero: u32,
    one: u32,
    index0: u32,
    native: Option<native::State>,
    shared_load_barrier: crate::blocks::BarrierSites,
    shared_branch_barrier: crate::blocks::BarrierSites,
    guard_region: Option<Guard>,
    /// Cooperative-matrix modules use the Vulkan memory model. Plain workgroup
    /// accesses are then private, and barriers without availability do not
    /// publish them.
    vulkan_memory_model: bool,
}

pub(crate) fn native_module(
    guest: &Guest,
    prepared: &crate::source::Prepared,
    specialization: &crate::interface::Specialization,
) -> Result<(Vec<u8>, crate::interface::ControlFlow), Error> {
    module_inner(guest, prepared, Some(specialization))
}

fn module_inner(
    guest: &Guest,
    prepared: &crate::source::Prepared,
    specialization: Option<&crate::interface::Specialization>,
) -> Result<(Vec<u8>, crate::interface::ControlFlow), Error> {
    let insts = &prepared.instructions;
    let analysis = &prepared.analysis;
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
    let mut code = Gen::prepare(&mut module, glsl, guest, prepared, specialization)?;
    if let Some(native) = code.native.as_mut() {
        native.root_hints = native::root_hints::Hints::plan(analysis);
    }
    let forward = &prepared.flow.0;
    let dispatch = &prepared.dispatch;
    let control_flow = if forward.is_some() {
        crate::interface::ControlFlow::Structured
    } else if dispatch.instruction_dispatch {
        crate::interface::ControlFlow::InstructionDispatch
    } else {
        crate::interface::ControlFlow::BlockDispatch
    };
    code.open_function(function, guest);
    if let Some((nodes, falls)) = forward {
        code.forward_flow(guest, insts, nodes)?;
        if *falls {
            let address = code.native_u64(insts.len() as u64 * 16);
            code.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
            code.module.ret();
        }
    } else {
        let steps = &dispatch.steps;
        let mut labels = Vec::with_capacity(steps.len());
        for _ in steps {
            labels.push(code.module.id());
        }
        let case_labels: BTreeMap<_, _> = steps
            .iter()
            .zip(&labels)
            .map(|(step, &label)| (step.index, label))
            .collect();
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
            let mut index = step.index;
            while index < step.body_end {
                let available = step.body_end - index;
                index += code.guest_sequence(guest, insts, index, available)?;
            }
            if code.shared_branch_barrier.contains(&step.body_end) {
                code.subgroup_shared_barrier();
            }
            // Switch cases may fall through to subsequent case heads. Keep
            // every indirect entry, but redispatch only guest control changes.
            if let Term::Fall(next) = step.term
                && let Some(&label) = case_labels.get(&next)
            {
                code.module.branch(label);
            } else {
                code.term(&step.term, exit, after)?;
            }
        }
        code.module.label_id(after);
        code.module.branch(cont);
        code.module.label_id(cont);
        code.module.branch(head);
        code.module.label_id(exit);
        code.native_return();
    }
    code.module.function_end();
    code.native_outlined_spans_emit();
    code.native_fault_capture_emit();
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
    code.native_packed_half_modes(function);
    code.native_denorm_flush_mode(function);
    code.native_vertex_modes(function);
    Ok((code.module.finish(), control_flow))
}

fn take_module(module: &mut Module) -> Module {
    std::mem::replace(module, Module::new())
}
