//! Retain the stage and access meaning at the launch that owns each input.
use super::ShaderPacket;
use crate::{
    Draw, DrawArgs, Error, InputRole, PhysicalReadRole, PhysicalSlice, Pipeline, Recorder,
    hazards::{Scope, Use, UseRef},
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

#[derive(Default)]
pub(crate) struct BufferEffects {
    pub groups: Vec<(Arc<[Use]>, P)>,
    pub direct: Vec<Use>,
    pub shader_writes: bool,
}

impl BufferEffects {
    fn add(
        &mut self,
        recorder: &mut Recorder<'_>,
        range: &PhysicalSlice,
        scope: Scope,
        role: InputRole,
    ) -> Result<(), Error> {
        recorder.admit_physical(range, true, scope.write, false, role)?;
        // Private, non-writable leases are initialized once in coherent host
        // memory. Submit already requires their preparation receipt; packets
        // retain the allocation through physical completion. No GPU writer
        // exists for these exact bytes, including across retained replays.
        if !(range.is_private_data() && !range.writable && !scope.write) {
            self.shader_writes |= scope.write;
            if range.span.len != 0 {
                self.direct.push(Use {
                    span: range.span.clone(),
                    scope,
                });
            }
        }
        Ok(())
    }

    pub fn packet(
        &mut self,
        recorder: &mut Recorder<'_>,
        packet: &ShaderPacket,
        pipeline: &Pipeline,
        graphics: bool,
    ) -> Result<(), Error> {
        self.inputs(recorder, &packet.uses, pipeline, graphics)?;
        for material in packet.materials.iter().flatten() {
            self.inputs(recorder, material.buffers(), pipeline, graphics)?;
        }
        Ok(())
    }

    fn inputs(
        &mut self,
        recorder: &mut Recorder<'_>,
        inputs: &crate::PhysicalInputs,
        pipeline: &Pipeline,
        graphics: bool,
    ) -> Result<(), Error> {
        let stages = shader_stages(pipeline.0.stages);
        let trace_roles = crate::input_authority_diagnostics();
        for (rows, plan) in inputs.groups() {
            if !trace_roles && let Some(plan) = plan {
                plan.admit(recorder)?;
                self.shader_writes |= plan.shader_writes;
                if !plan.uses.is_empty() {
                    self.groups.push((plan.uses.clone(), stages));
                }
                continue;
            }
            for use_ in rows {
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
                    if trace_roles {
                        role(use_.read_role, pipeline, graphics, use_.write)
                    } else {
                        InputRole::Other
                    },
                )?;
            }
        }
        Ok(())
    }

    pub fn draw(
        &mut self,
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
            self.add(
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
            self.add(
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
                    self.indirect(recorder, &source.slice(0, u64::from(*count) * size)?)?;
                } else if *count <= 64 {
                    for i in 0..*count {
                        self.indirect(
                            recorder,
                            &source.slice(u64::from(i) * u64::from(*stride), size)?,
                        )?;
                    }
                } else {
                    // Bound CPU planning even for very large padded multi-draws.
                    let end = u64::from(*count - 1) * u64::from(*stride) + size;
                    self.indirect(recorder, &source.slice(0, end)?)?;
                }
            }
            DrawArgs::MeshIndirect { source } if narrow && source.size() >= 12 => {
                self.indirect(recorder, &source.slice(0, 12)?)?;
            }
            DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                self.indirect(recorder, source)?;
            }
            _ => {}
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
            InputRole::Indirect,
        )
    }

    pub fn iter(&self) -> impl Iterator<Item = UseRef<'_>> + Clone {
        self.groups
            .iter()
            .flat_map(|(group, stages)| {
                group.iter().map(move |usage| UseRef {
                    span: &usage.span,
                    scope: Scope::new(*stages, usage.scope.access, usage.scope.write),
                })
            })
            .chain(self.direct.iter().map(Use::borrow))
    }
}

fn index_window(
    index: &PhysicalSlice,
    ty: vk::IndexType,
    args: &DrawArgs,
) -> Option<PhysicalSlice> {
    let DrawArgs::Indexed {
        count,
        instances,
        first,
        ..
    } = args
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
