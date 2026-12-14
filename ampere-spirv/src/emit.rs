//! Native module orchestration and owned SPIR-V emission state.
use rspirv2::core::operands::{Capability, ExecutionMode};
use rspirv2::{core::operands::ExecutionModel, operand::LiteralInteger};
use std::collections::{BTreeMap, BTreeSet};

use crate::attribute::{self, Slot};
use crate::blocks::Term;
use crate::decode::{Alu, BranchGuard, Cmp, Dest, Guard, Inst, Operand, Val};
use crate::error::Error;
use crate::program::{Guest, Stage};
use crate::spirv::{Emitted, Module};
mod alu;
mod attributes;
mod collectives;
mod comparison;
mod constants;
mod control;
mod conversions;
mod declarations;
mod dispatch;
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
    cbuf: u32,
    memory: u32,
    local: u32,
    images: BTreeMap<u8, (u32, u32, u32, u32)>,
    inputs: BTreeMap<Slot, u32>,
    input_types: BTreeMap<Slot, u32>,
    outputs: BTreeMap<Slot, u32>,
    builtins: BTreeMap<u32, u32>,
    position: Option<u32>,
    /// Vertex varying outputs, and the component whose guest default they need.
    varying_defaults: Vec<(u32, u8)>,
    stage: Stage,
    fragment_interpolation: [u8; 32],
    out_float: u32,
    in_float: u32,
    zero: u32,
    one: u32,
    index0: u32,
    native: Option<native::State>,
    fma_rtz_helper: Option<(u32, u32)>,
    shared_load_barrier: crate::blocks::BarrierSites,
    shared_branch_barrier: crate::blocks::BarrierSites,
    guard_region: Option<Guard>,
    /// Instruction-only prefix of an entry-wide structured fragment arm.
    fragment_uniform_entry: bool,
    /// Cooperative-matrix modules use the Vulkan memory model. Plain workgroup
    /// accesses are then private, and barriers without availability do not
    /// publish them.
    vulkan_memory_model: bool,
    /// Shared function epilogue (`OpLoopMerge` merge block) when fault-latch
    /// flushing is active, deduplicating `native_fault_flush` across exits.
    return_epilogue: Option<u32>,
    /// Nesting depth of inner `OpLoopMerge` constructs inside `main`.
    loop_depth: usize,
}

pub(crate) fn native_module(
    guest: &Guest,
    prepared: &crate::source::Prepared,
    specialization: &crate::interface::Specialization,
) -> Result<(Emitted, crate::interface::ControlFlow), Error> {
    module_inner(guest, prepared, Some(specialization))
}

fn module_inner(
    guest: &Guest,
    prepared: &crate::source::Prepared,
    specialization: Option<&crate::interface::Specialization>,
) -> Result<(Emitted, crate::interface::ControlFlow), Error> {
    let insts = &prepared.instructions;
    let analysis = &prepared.analysis;
    let mut module = Module::new();
    module.enable_fma(
        specialization
            .map(|spec| spec.shader_fma)
            .unwrap_or_default(),
    );
    module.capability_shader();
    module.capability(Capability::Geometry);
    module.capability(Capability::Tessellation);
    module.capability(Capability::ImageQuery);
    module.capability(Capability::GroupNonUniform);
    module.capability(Capability::GroupNonUniformVote);
    module.capability(Capability::GroupNonUniformArithmetic);
    module.capability(Capability::GroupNonUniformBallot);
    module.capability(Capability::GroupNonUniformShuffle);
    module.capability(Capability::GroupNonUniformClustered);
    let glsl = module.import_glsl();
    let vulkan_memory_model = specialization.is_some_and(|spec| {
        spec.cooperative_matrix
            || (spec.vulkan_memory_model
                && guest.stage == Stage::Compute
                && guest.words.iter().any(|word| {
                    matches!(word.opcode(), 0x381 | 0x981 | 0x386 | 0x986) && word.bits(77, 4) == 5
                }))
    });
    if specialization.is_some() {
        module.physical_memory_model(vulkan_memory_model);
    } else {
        module.memory_model();
    }
    let function = module.id();
    let mut code = Gen::prepare(
        &mut module,
        glsl,
        guest,
        prepared,
        specialization,
        vulkan_memory_model,
    )?;
    let forward = &prepared.flow.0;
    let dispatch = &prepared.dispatch;
    let admitted_forward = prepared.flow.2.is_some()
        && specialization.is_some_and(|spec| {
            let mut required = 0u32;
            for usage in &analysis.native_constants {
                if usage.minimum_bytes != 0
                    && usize::from(usage.bank) < crate::interface::CBUF_COUNT
                {
                    required |= 1u32 << usage.bank;
                }
            }
            if analysis.qualified_constant_bytes.is_some_and(|b| b != 0) {
                required |= 1u32 << 1;
            }
            (spec.qualified_constant_banks & required) == required
        });
    let no_dispatch_islands = prepared.flow.1.values().all(|island| {
        matches!(
            island.body,
            flow::IslandBody::Forward
                | flow::IslandBody::BreakJoin(_)
                | flow::IslandBody::Guarded { straight: true, .. }
        )
    });
    let control_flow = if (forward.is_some() && no_dispatch_islands) || admitted_forward {
        crate::interface::ControlFlow::Structured
    } else if dispatch.instruction_dispatch {
        crate::interface::ControlFlow::InstructionDispatch
    } else {
        crate::interface::ControlFlow::BlockDispatch
    };
    code.open_function(function, guest);
    let epilogue = code.open_return_epilogue();
    if let Some((nodes, falls)) = forward {
        code.native_static_constant_domain_enter(guest, &analysis.native_constants);
        code.forward_flow(guest, insts, dispatch, nodes)?;
        if *falls {
            if code.native_fault_reporting() {
                let address = code.native_u64(insts.len() as u64 * 16);
                code.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
            }
            code.module.ret();
        }
        code.native_constant_domain_leave();
    } else if let Some(qualified) = &prepared.flow.2 {
        code.qualified_source_flow(
            guest,
            insts,
            dispatch,
            qualified,
            &prepared.flow.1,
            &analysis.native_constants,
        )?;
    } else {
        code.native_static_constant_domain_enter(guest, &analysis.native_constants);
        code.dispatch_flow(guest, insts, dispatch, &prepared.flow.1)?;
        code.native_constant_domain_leave();
    }
    code.close_return_epilogue(epilogue);
    code.module.function_end();
    code.native_page_table_emit();
    code.native_constant_loads_emit();
    code.native_matrix_loads_emit();
    code.native_fault_report_emit();
    code.native_fault_capture_emit();
    code.fma_rtz_emit();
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
        Stage::Vertex => ExecutionModel::Vertex,
        Stage::TessControl => ExecutionModel::TessellationControl,
        Stage::TessEval => ExecutionModel::TessellationEvaluation,
        Stage::Geometry => ExecutionModel::Geometry,
        Stage::Fragment => ExecutionModel::Fragment,
        Stage::Compute | Stage::Task | Stage::Mesh => ExecutionModel::GLCompute,
    };
    let (model, function) = if guest.mesh.is_some() {
        (
            if guest.stage == Stage::Task {
                ExecutionModel::TaskEXT
            } else {
                ExecutionModel::MeshEXT
            },
            code.native_mesh_entry(function)?,
        )
    } else {
        (model, function)
    };
    code.module.entry(model, function, &interface);
    if guest.stage == Stage::Fragment {
        code.module
            .execution_mode(function, ExecutionMode::OriginUpperLeft);
        if guest.info.fragment_depth {
            code.module
                .execution_mode(function, ExecutionMode::DepthReplacing);
        }
        let has_memory_write = code.native_fault_reporting()
            || (analysis.global_access & crate::interface::ACCESS_WRITE) != 0
            || analysis
                .images
                .iter()
                .any(|u| (u.access & crate::interface::ACCESS_WRITE) != 0);
        if !code.module.has_discard()
            && !guest.info.fragment_depth
            && !guest.info.fragment_sample_mask
            && !has_memory_write
        {
            code.module
                .execution_mode(function, ExecutionMode::EarlyFragmentTests);
        }
    }
    if matches!(guest.stage, Stage::Compute | Stage::Task | Stage::Mesh) {
        let [x, y, z] = guest.local_size.map(LiteralInteger);
        code.module
            .execution_mode(function, ExecutionMode::LocalSize(x, y, z));
    }
    code.native_mesh_modes(function);
    code.native_packed_half_modes(function);
    code.native_denorm_flush_mode(function);
    code.native_vertex_modes(function);
    Ok((code.module.finish()?, control_flow))
}

fn take_module(module: &mut Module) -> Module {
    std::mem::replace(module, Module::new())
}
