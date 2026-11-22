//! Retain the stage and access meaning at the launch that owns each input.
use super::ShaderPacket;
use crate::{
    Draw, DrawArgs, Error, PhysicalSlice, Recorder,
    hazards::{Scope, Use, Uses},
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

#[derive(Default)]
pub(super) struct Capture {
    uses: Uses,
    pub operands: usize,
    pub shader_writes: bool,
}

impl Capture {
    fn add(
        &mut self,
        recorder: &mut Recorder<'_>,
        range: &PhysicalSlice,
        scope: Scope,
    ) -> Result<(), Error> {
        recorder.admit_physical(range, true, scope.write, false)?;
        // Private, non-writable leases are initialized once in coherent host
        // memory. Submit already requires their preparation receipt; packets
        // retain the allocation through physical completion. No GPU writer
        // exists for these exact bytes, including across retained replays.
        if !(range.is_private_data() && !range.writable && !scope.write) {
            self.operands += 1;
            self.shader_writes |= scope.write;
            self.uses.add(&range.span, scope);
        }
        Ok(())
    }

    pub fn packet(
        &mut self,
        recorder: &mut Recorder<'_>,
        packet: &ShaderPacket,
        stages: S,
    ) -> Result<(), Error> {
        let stages = shader_stages(stages);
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
            self.add(
                recorder,
                &use_.range,
                Scope::new(stages, access, use_.write),
            )?;
        }
        Ok(())
    }

    pub fn draw(&mut self, recorder: &mut Recorder<'_>, draw: &Draw) -> Result<(), Error> {
        for (_, vertex) in draw.vertices.iter() {
            self.add(
                recorder,
                vertex,
                Scope::new(P::VERTEX_ATTRIBUTE_INPUT, A::VERTEX_ATTRIBUTE_READ, false),
            )?;
        }
        if let Some((index, _)) = &draw.index {
            self.add(
                recorder,
                index,
                Scope::new(P::INDEX_INPUT, A::INDEX_READ, false),
            )?;
        }
        if let DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } = &draw.args {
            self.indirect(recorder, source)?;
        }
        Ok(())
    }

    pub fn indirect(
        &mut self,
        recorder: &mut Recorder<'_>,
        source: &PhysicalSlice,
    ) -> Result<(), Error> {
        self.add(
            recorder,
            source,
            Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
        )
    }

    pub fn finish(self) -> Vec<Use> {
        self.uses.finish()
    }
}
