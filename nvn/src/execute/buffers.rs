//! Admit original shader inputs; retain only exact dynamic operand slices.
use super::ShaderPacket;
use crate::{
    Draw, DrawArgs, Error, InputRole, PhysicalReadRole, PhysicalSlice, Pipeline, Recorder,
    hazards::{BufferScope, Scope, Use, UseRef},
};
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P, ShaderStageFlags as S};

pub(super) fn shader_stages(stages: S) -> P {
    let mut result = P::empty();
    let mut known = S::empty();
    for (shader, pipeline) in [
        (S::VERTEX, P::VERTEX_SHADER),
        (S::TESSELLATION_CONTROL, P::TESSELLATION_CONTROL_SHADER),
        (
            S::TESSELLATION_EVALUATION,
            P::TESSELLATION_EVALUATION_SHADER,
        ),
        (S::GEOMETRY, P::GEOMETRY_SHADER),
        (S::FRAGMENT, P::FRAGMENT_SHADER),
        (S::COMPUTE, P::COMPUTE_SHADER),
        (S::TASK_EXT, P::TASK_SHADER_EXT),
        (S::MESH_EXT, P::MESH_SHADER_EXT),
    ] {
        known |= shader;
        if stages.intersects(shader) {
            result |= pipeline;
        }
    }
    if stages.is_empty() || !(stages & !known).is_empty() {
        P::ALL_COMMANDS
    } else {
        result
    }
}

fn inputs(packet: &ShaderPacket) -> impl Iterator<Item = &crate::PhysicalInputs> + Clone {
    std::iter::once(&packet.uses).chain(packet.materials.iter().flatten().map(|m| m.buffers()))
}

pub(super) fn admit(
    recorder: &mut Recorder<'_>,
    packet: &ShaderPacket,
    pipeline: &Pipeline,
    graphics: bool,
) -> Result<(P, bool, BufferScope, bool), Error> {
    let mut stages = 0u8;
    let mut roots_ordered = true;
    for (stage, root) in packet.roots.iter() {
        if *stage >= 8 || stages & (1 << stage) != 0 {
            return Err(Error::Invalid("shader root position"));
        }
        if !root.belongs(&pipeline.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let bit = 1 << stage;
        roots_ordered &= stages < bit;
        stages |= bit;
    }
    let trace_roles = crate::input_authority_diagnostics();
    let mut effects = crate::physical::InputEffects::default();
    for group in inputs(packet).flat_map(crate::PhysicalInputs::groups) {
        if !trace_roles && let Some(scope) = group.admit(recorder)? {
            effects.join(scope);
            continue;
        }
        for input in &group.rows {
            recorder.admit_physical(
                &input.range,
                true,
                input.write,
                false,
                if trace_roles {
                    role(input.read_role, pipeline, graphics, input.write)
                } else {
                    InputRole::Other
                },
            )?;
            effects.join(crate::physical::InputEffects::of(input));
        }
    }
    let stages = shader_stages(pipeline.0.stages);
    Ok((
        stages,
        effects.shader_writes,
        BufferScope {
            scope: if effects.present {
                shader_scope(stages, effects.write)
            } else {
                Scope::default()
            },
            conditional_write: effects.conditional_write,
        },
        roots_ordered,
    ))
}

pub(super) fn uses(packet: &ShaderPacket, stages: P) -> impl Iterator<Item = UseRef<'_>> + Clone {
    inputs(packet)
        .flat_map(crate::PhysicalInputs::groups)
        .flat_map(|group| group.effect_rows())
        .map(move |(span, write)| UseRef {
            span,
            scope: shader_scope(stages, write),
        })
}

fn add(
    rows: &mut Vec<Use>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    range: &PhysicalSlice,
    scope: Scope,
    role: InputRole,
) -> Result<(), Error> {
    recorder.admit_physical(range, true, scope.write, false, role)?;
    // Private, non-writable leases already carry their preparation receipt.
    // They have no GPU writer, including across retained replays.
    if range.span.len != 0 && !(range.is_private_data() && !range.writable && !scope.write) {
        total.add(&range.span, scope);
        rows.push(Use {
            span: range.span.clone(),
            scope,
        });
    }
    Ok(())
}

pub(super) fn draw(
    rows: &mut Vec<Use>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    draw: &Draw,
    dynamic_vertex_input: bool,
) -> Result<(), Error> {
    let narrow = draw.diagnostics.is_none();
    for (binding, vertex) in draw.vertices.iter() {
        let window = if narrow && dynamic_vertex_input {
            draw.vertex_input
                .as_ref()
                .and_then(|input| input.fetch_window(*binding, &draw.args))
                .and_then(|r| vertex.slice(r.start, r.end - r.start).ok())
        } else {
            None
        };
        add(
            rows,
            total,
            recorder,
            window.as_ref().unwrap_or(vertex),
            Scope::new(P::VERTEX_ATTRIBUTE_INPUT, A::VERTEX_ATTRIBUTE_READ, false),
            InputRole::Vertex,
        )?;
    }
    if let Some((index, ty)) = &draw.index {
        let window = if narrow {
            index_window(index, *ty, &draw.args)
        } else {
            None
        };
        add(
            rows,
            total,
            recorder,
            window.as_ref().unwrap_or(index),
            Scope::new(P::INDEX_INPUT, A::INDEX_READ, false),
            InputRole::Index,
        )?;
    }
    match &draw.args {
        DrawArgs::Indirect {
            source,
            indexed,
            count,
            stride,
        } if narrow && *count != 0 => {
            let size = if *indexed { 20u64 } else { 16 };
            if *count == 1 || u64::from(*stride) == size {
                indirect(
                    rows,
                    total,
                    recorder,
                    &source.slice(0, u64::from(*count) * size)?,
                )?;
            } else if *count <= 64 {
                for i in 0..*count {
                    indirect(
                        rows,
                        total,
                        recorder,
                        &source.slice(u64::from(i) * u64::from(*stride), size)?,
                    )?;
                }
            } else {
                // Bound CPU planning even for very large padded multi-draws.
                let end = u64::from(*count - 1) * u64::from(*stride) + size;
                indirect(rows, total, recorder, &source.slice(0, end)?)?;
            }
        }
        DrawArgs::MeshIndirect { source } if narrow && source.size() >= 12 => {
            indirect(rows, total, recorder, &source.slice(0, 12)?)?;
        }
        DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
            indirect(rows, total, recorder, source)?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn indirect(
    rows: &mut Vec<Use>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    source: &PhysicalSlice,
) -> Result<(), Error> {
    add(
        rows,
        total,
        recorder,
        source,
        Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
        InputRole::Indirect,
    )
}

fn shader_scope(stages: P, write: bool) -> Scope {
    let read = A::SHADER_READ | A::UNIFORM_READ;
    Scope::new(
        stages,
        if write { read | A::SHADER_WRITE } else { read },
        write,
    )
}

fn index_window(
    index: &PhysicalSlice,
    ty: vk::IndexType,
    args: &DrawArgs,
) -> Option<PhysicalSlice> {
    let DrawArgs::Indexed(vk::DrawIndexedIndirectCommand {
        index_count: count,
        instance_count: instances,
        first_index: first,
        ..
    }) = args
    else {
        return None;
    };
    if *count == 0 || *instances == 0 || first.checked_add(*count - 1).is_none() {
        return None;
    }
    let width = match ty {
        vk::IndexType::UINT8_EXT => 1u64,
        vk::IndexType::UINT16 => 2,
        vk::IndexType::UINT32 => 4,
        _ => return None,
    };
    index
        .slice(u64::from(*first) * width, u64::from(*count) * width)
        .ok()
}

fn role(owner: PhysicalReadRole, pipeline: &Pipeline, graphics: bool, write: bool) -> InputRole {
    let owner = match owner {
        PhysicalReadRole::DescriptorBuffer(binding) => {
            match pipeline.0.bindings.get(&binding).map(|b| b.kind) {
                Some(vk::DescriptorType::UNIFORM_BUFFER) => PhysicalReadRole::Uniform,
                Some(vk::DescriptorType::STORAGE_BUFFER) => PhysicalReadRole::Storage,
                _ => owner,
            }
        }
        _ => owner,
    };
    match (owner, graphics, write) {
        (PhysicalReadRole::Storage, true, false) => InputRole::GraphicsStorage,
        (PhysicalReadRole::Storage, true, true) => InputRole::GraphicsStorageWrite,
        (PhysicalReadRole::Storage, false, false) => InputRole::ComputeStorage,
        (PhysicalReadRole::Storage, false, true) => InputRole::ComputeStorageWrite,
        (PhysicalReadRole::Uniform, _, _) => InputRole::Uniform,
        (PhysicalReadRole::DescriptorBuffer(_), _, _) => InputRole::DescriptorBuffer,
        (PhysicalReadRole::Private, _, _) => InputRole::Other,
    }
}
