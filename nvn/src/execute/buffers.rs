//! Retain the stage and access meaning at the launch that owns each input.
use super::{Action, Pipeline, ShaderPacket};
use crate::{
    DrawArgs, PhysicalSlice,
    hazards::{Scope, Use, Uses},
};
use ash::vk;
use std::sync::Arc;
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

pub(super) fn collect(pipeline: &Pipeline, packet: &ShaderPacket, action: &Action) -> Arc<[Use]> {
    let mut uses = Uses::default();
    let stages = shader_stages(pipeline.0.stages);
    let mut add = |range: &PhysicalSlice, scope: Scope| {
        // Private, non-writable leases are initialized once in coherent host
        // memory. Submit already requires their preparation receipt; packets
        // retain the allocation through physical completion. No GPU writer
        // exists for these exact bytes, including across retained replays.
        if !(range.is_private_data() && !range.writable && !scope.write) {
            uses.add(&range.span, scope);
        }
    };
    for use_ in packet
        .uses
        .iter()
        .chain(packet.materials.iter().flat_map(|m| m.buffers()))
    {
        let access = A::SHADER_READ
            | A::UNIFORM_READ
            | if use_.write {
                A::SHADER_WRITE
            } else {
                A::empty()
            };
        add(&use_.range, Scope::new(stages, access, use_.write));
    }
    match action {
        Action::Draw(draw) => {
            for (_, vertex) in draw.vertices.iter() {
                add(
                    vertex,
                    Scope::new(P::VERTEX_ATTRIBUTE_INPUT, A::VERTEX_ATTRIBUTE_READ, false),
                );
            }
            if let Some((index, _)) = &draw.index {
                add(index, Scope::new(P::INDEX_INPUT, A::INDEX_READ, false));
            }
            if let DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } =
                &draw.args
            {
                add(
                    source,
                    Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
                );
            }
        }
        Action::Indirect(source) => {
            add(
                source,
                Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
            );
        }
        Action::Dispatch(_) => {}
    }
    uses.finish().into()
}
