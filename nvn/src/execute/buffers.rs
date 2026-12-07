//! Admit original shader inputs; retain only exact dynamic operand slices.
use super::ShaderPacket;
use crate::{
    Draw, DrawArgs, Error, PhysicalSlice, Pipeline, Recorder,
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
    packet
        .uses
        .products()
        .chain(packet.materials.iter().flatten().map(|m| m.buffers()))
}

pub(super) fn groups(
    packet: &ShaderPacket,
) -> impl Iterator<Item = &std::sync::Arc<crate::physical::InputGroup>> + Clone {
    inputs(packet).flat_map(|input| {
        let (a, b) = input.group_slices();
        a.iter().chain(b)
    })
}

#[inline]
pub(super) fn visit_groups(
    packet: &ShaderPacket,
    mut visit: impl FnMut(&crate::physical::InputGroup),
) {
    for product in packet.uses.products() {
        let (a, b) = product.group_slices();
        for group in a {
            visit(group);
        }
        for group in b {
            visit(group);
        }
    }
    for material in &packet.materials {
        let Some(material) = material else { continue };
        let (a, b) = material.buffers().group_slices();
        for group in a {
            visit(group);
        }
        for group in b {
            visit(group);
        }
    }
}

pub(super) fn admit(
    recorder: &mut Recorder<'_>,
    packet: &ShaderPacket,
    pipeline: &Pipeline,
    _graphics: bool,
) -> Result<(P, bool, BufferScope, super::GuestSummary), Error> {
    let mut effects = crate::physical::InputEffects::default();
    let mut summary = super::GuestSummary {
        min_addr: u64::MAX,
        max_addr: 0,
        buckets: [0; 4],
        has_envelope: false,
        known_complete: true,
        writes: false,
        any_access: false,
        has_non_guest: false,
    };
    #[cold]
    #[inline(never)]
    fn admit_group_fallback(
        recorder: &mut Recorder<'_>,
        group: &crate::physical::InputGroup,
        effects: &mut crate::physical::InputEffects,
    ) -> Result<(), Error> {
        for input in &group.rows {
            recorder.admit_physical(&input.range, true, input.write, false)?;
            effects.join(crate::physical::InputEffects::of(input));
        }
        Ok(())
    }
    #[inline(always)]
    fn admit_group(
        recorder: &mut Recorder<'_>,
        group: &std::sync::Arc<crate::physical::InputGroup>,
        effects: &mut crate::physical::InputEffects,
        summary: &mut super::GuestSummary,
    ) -> Result<(), Error> {
        if let Some(scope) = group.admit(recorder)? {
            effects.join(scope);
        } else {
            admit_group_fallback(recorder, group, effects)?;
        }
        if group.has_non_guest_effect() {
            summary.has_non_guest = true;
        }
        if group.has_guest_access() {
            summary.any_access = true;
            if group.has_guest_writes() {
                summary.writes = true;
            }
            summary.buckets =
                crate::physical::inputs::buckets_or(summary.buckets, group.guest_buckets());
            if let Some(env) = group.guest_envelope() {
                if !env.is_empty() {
                    summary.min_addr = summary.min_addr.min(env.start);
                    summary.max_addr = summary.max_addr.max(env.end);
                    summary.has_envelope = true;
                }
            } else {
                summary.known_complete = false;
            }
        }
        Ok(())
    }
    for product in packet.uses.products() {
        for slab in product.private_slabs() {
            if !std::sync::Arc::ptr_eq(recorder.ctx, &slab.ctx) {
                return Err(Error::WrongDevice);
            }
        }
        let (a, b) = product.group_slices();
        for group in a {
            admit_group(recorder, group, &mut effects, &mut summary)?;
        }
        for group in b {
            admit_group(recorder, group, &mut effects, &mut summary)?;
        }
    }
    for material in &packet.materials {
        let Some(material) = material else { continue };
        let (a, b) = material.buffers().group_slices();
        for group in a {
            admit_group(recorder, group, &mut effects, &mut summary)?;
        }
        for group in b {
            admit_group(recorder, group, &mut effects, &mut summary)?;
        }
    }
    let stages = shader_stages(pipeline.0.stages);
    let write = effects.write || packet.global_writes;
    Ok((
        stages,
        effects.shader_writes || packet.global_writes,
        BufferScope {
            scope: if effects.present || packet.global_writes {
                shader_scope(stages, write)
            } else {
                Scope::default()
            },
            conditional_write: effects.conditional_write,
        },
        summary,
    ))
}

pub(super) fn uses(packet: &ShaderPacket, stages: P) -> impl Iterator<Item = UseRef<'_>> + Clone {
    groups(packet)
        .flat_map(|group| group.effect_rows())
        .map(move |(span, write)| UseRef {
            span,
            scope: shader_scope(stages, write),
        })
}

#[inline]
pub(super) fn try_visit_uses<B>(
    packet: &ShaderPacket,
    stages: P,
    mut visit: impl FnMut(UseRef<'_>) -> std::ops::ControlFlow<B>,
) -> std::ops::ControlFlow<B> {
    let read_scope = shader_scope(stages, false);
    let write_scope = shader_scope(stages, true);
    for product in packet.uses.products() {
        let (a, b) = product.group_slices();
        for group in a {
            group.try_visit_effect_rows(|span, write| {
                visit(UseRef {
                    span,
                    scope: if write { write_scope } else { read_scope },
                })
            })?;
        }
        for group in b {
            group.try_visit_effect_rows(|span, write| {
                visit(UseRef {
                    span,
                    scope: if write { write_scope } else { read_scope },
                })
            })?;
        }
    }
    for material in &packet.materials {
        let Some(material) = material else { continue };
        let (a, b) = material.buffers().group_slices();
        for group in a {
            group.try_visit_effect_rows(|span, write| {
                visit(UseRef {
                    span,
                    scope: if write { write_scope } else { read_scope },
                })
            })?;
        }
        for group in b {
            group.try_visit_effect_rows(|span, write| {
                visit(UseRef {
                    span,
                    scope: if write { write_scope } else { read_scope },
                })
            })?;
        }
    }
    std::ops::ControlFlow::Continue(())
}

fn add_subslice(
    rows: &mut smallvec::SmallVec<[Use; 4]>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    range: &PhysicalSlice,
    sub_offset: u64,
    sub_len: u64,
    scope: Scope,
) -> Result<(), Error> {
    recorder.admit_physical_subslice(range, sub_offset, sub_len, true, scope.write, false)?;
    // Private, non-writable leases already carry their preparation receipt.
    // They have no GPU writer, including across retained replays.
    if sub_len != 0 && !(range.is_private_data() && !range.writable && !scope.write) {
        let span = if sub_offset == 0 && sub_len == range.span.len {
            range.span.clone()
        } else {
            range.span.slice(sub_offset, sub_len)
        };
        total.add(&span, scope);
        rows.push(Use { span, scope });
    }
    Ok(())
}

pub(super) fn draw(
    rows: &mut smallvec::SmallVec<[Use; 4]>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    draw: &Draw,
    dynamic_vertex_input: bool,
) -> Result<(), Error> {
    for (binding, vertex) in draw.vertices.iter() {
        let (sub_offset, sub_len) = if dynamic_vertex_input
            && let Some(r) = draw
                .vertex_input
                .as_ref()
                .and_then(|input| input.fetch_window(*binding, &draw.args))
            && r.start < r.end
            && r.start <= vertex.size()
            && r.end - r.start <= vertex.size() - r.start
        {
            (r.start, r.end - r.start)
        } else {
            (0, vertex.size())
        };
        add_subslice(
            rows,
            total,
            recorder,
            vertex,
            sub_offset,
            sub_len,
            Scope::new(P::VERTEX_ATTRIBUTE_INPUT, A::VERTEX_ATTRIBUTE_READ, false),
        )?;
    }
    if let Some((index, ty)) = &draw.index {
        let (sub_offset, sub_len) =
            index_window_range(index, *ty, &draw.args).unwrap_or((0, index.size()));
        add_subslice(
            rows,
            total,
            recorder,
            index,
            sub_offset,
            sub_len,
            Scope::new(P::INDEX_INPUT, A::INDEX_READ, false),
        )?;
    }
    match &draw.args {
        DrawArgs::Indirect {
            source,
            indexed,
            count,
            stride,
        } if *count != 0 => {
            let size = if *indexed { 20u64 } else { 16 };
            if *count == 1 || u64::from(*stride) == size {
                indirect_subslice(rows, total, recorder, source, 0, u64::from(*count) * size)?;
            } else if *count <= 64 {
                for i in 0..*count {
                    indirect_subslice(
                        rows,
                        total,
                        recorder,
                        source,
                        u64::from(i) * u64::from(*stride),
                        size,
                    )?;
                }
            } else {
                // Bound CPU planning even for very large padded multi-draws.
                let end = u64::from(*count - 1) * u64::from(*stride) + size;
                indirect_subslice(rows, total, recorder, source, 0, end)?;
            }
        }
        DrawArgs::MeshIndirect { source } if source.size() >= 12 => {
            indirect_subslice(rows, total, recorder, source, 0, 12)?;
        }
        DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
            indirect(rows, total, recorder, source)?;
        }
        _ => {}
    }
    Ok(())
}

fn indirect_subslice(
    rows: &mut smallvec::SmallVec<[Use; 4]>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    source: &PhysicalSlice,
    offset: u64,
    size: u64,
) -> Result<(), Error> {
    if size == 0 || offset > source.size() || size > source.size() - offset {
        return Err(Error::Invalid("physical slice bounds"));
    }
    add_subslice(
        rows,
        total,
        recorder,
        source,
        offset,
        size,
        Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
    )
}

pub(super) fn indirect(
    rows: &mut smallvec::SmallVec<[Use; 4]>,
    total: &mut BufferScope,
    recorder: &mut Recorder<'_>,
    source: &PhysicalSlice,
) -> Result<(), Error> {
    add_subslice(
        rows,
        total,
        recorder,
        source,
        0,
        source.size(),
        Scope::new(P::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, false),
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

fn index_window_range(
    index: &PhysicalSlice,
    ty: vk::IndexType,
    args: &DrawArgs,
) -> Option<(u64, u64)> {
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
    let offset = u64::from(*first) * width;
    let size = u64::from(*count) * width;
    if size == 0 || offset > index.size() || size > index.size() - offset {
        return None;
    }
    Some((offset, size))
}
