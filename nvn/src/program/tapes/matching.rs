//! Reuse the recorded partition and native operands. Changed physical ranges
//! still prove every deferred-output dependency at its original operation.
use super::super::{buffers, outputs::Writes, stream::Entry};
use super::{
    identity::Identity,
    plan::{self, Kind},
};
use crate::{commands::Op, context::Context, execute::GeneratedIdentity, samples::Boundary};
use ash::vk::{AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use std::{collections::HashSet, sync::Arc};

impl Identity {
    pub fn matches(&self, ctx: &Context, entries: &[Entry<'_>], sources: &[u32]) -> bool {
        self.difference(ctx, entries, sources).is_none()
    }

    pub fn difference(
        &self,
        ctx: &Context,
        entries: &[Entry<'_>],
        sources: &[u32],
    ) -> Option<usize> {
        if self.sources != sources || self.kinds.len() != entries.len() {
            return Some(20);
        }
        // A newly aliased condition could otherwise leave an older private
        // mirror unchanged across a write through another condition.
        let mut gates = HashSet::with_capacity(self.gates.len());
        if !self
            .gates
            .iter()
            .all(|&at| gate(entries[at]).is_some_and(|key| gates.insert(key)))
        {
            return Some(24);
        }
        let same_gate =
            |id: u32, entry: Entry<'_>| gate(entries[self.gates[id as usize]]) == gate(entry);
        let mut pending = Writes::default();
        let mut group: Option<&Arc<GeneratedIdentity>> = None;
        let mut scope = [0; 4];
        for (entry, kind) in entries.iter().zip(&self.kinds) {
            let op = entry.op;
            let buffer_writes = entry_scope(ctx, *entry, &mut scope);
            let valid = match (kind, op) {
                (
                    Kind::Draw {
                        fixed,
                        counter,
                        gate: id,
                        copy_gate,
                        gate_flush,
                        flush,
                        images,
                        ..
                    },
                    Op::Launch(launch),
                ) => {
                    if let Some(fixed) = fixed {
                        group = Some(fixed);
                    }
                    if launch.draw().is_none()
                        || buffer_writes
                        || group.is_none_or(|fixed| !fixed.matches_proof(launch))
                    {
                        return Some(21);
                    }
                    if *counter != launch.samples.as_ref().map_or(0, |owner| owner.identity())
                        || match (id, entry.gate) {
                            (Some(id), Some(_)) => !same_gate(*id, *entry),
                            (None, None) => false,
                            _ => true,
                        }
                    {
                        return Some(22);
                    }
                    if !*flush && pending.touches(op)
                        || !*gate_flush
                            && *copy_gate
                            && pending.overlaps(&entry.gate.unwrap().read().span)
                    {
                        return Some(24);
                    }
                    if *flush || *gate_flush {
                        pending.clear();
                    }
                    launch
                        .image_owner()
                        .is_some_and(|owner| std::ptr::eq(images.as_ptr(), Arc::as_ptr(owner)))
                }
                (
                    Kind::Dispatch {
                        fixed,
                        scope,
                        writes,
                        flush,
                    },
                    Op::Launch(launch),
                ) => {
                    if entry.gate.is_some() || launch.needs_materials() || !fixed.matches(launch) {
                        return Some(21);
                    }
                    let mut current = [0; 2];
                    let mut writer = false;
                    for use_ in launch.buffer_uses() {
                        current[0] |= use_.scope.stages.as_raw();
                        current[1] |= use_.scope.access.as_raw();
                        writer |= use_.scope.write;
                    }
                    if writer && !*writes
                        || current.iter().zip(scope).any(|(now, old)| now & !old != 0)
                    {
                        return Some(23);
                    }
                    flush_or_disjoint(&mut pending, *flush, op)
                }
                (
                    Kind::Compare {
                        gate: id, flush, ..
                    },
                    Op::Compare(comparison),
                ) => {
                    comparison.batchable()
                        && same_gate(*id, *entry)
                        && flush_or_disjoint(&mut pending, *flush, op)
                }
                (Kind::Timestamp(position), Op::Timestamp(report)) => {
                    pending.record(op);
                    *position == report.position()
                }
                (Kind::Report(position, counter), Op::SampleReport(owner, report)) => {
                    pending.record(op);
                    *position == report.position() && *counter == owner.identity()
                }
                (Kind::Boundary((counter, reset)), Op::SampleBoundary(owner, boundary)) => {
                    pending.record(op);
                    *counter == owner.identity() && *reset == matches!(boundary, Boundary::Reset)
                }
                (Kind::Barrier(bits), Op::Barrier(barrier)) => {
                    if barrier.global_scope() {
                        pending.clear();
                    }
                    *bits
                        == [
                            barrier.guest_bits().unwrap_or(u32::MAX),
                            barrier.tiled_action().unwrap_or(u32::MAX),
                            u32::from(barrier.global_scope()),
                        ]
                }
                (Kind::ImageReplica { owners, regions }, Op::CopyImage(copy)) => {
                    copy.retained_replica()
                        && *regions == [copy.from, copy.to]
                        && owners[0].matches(&copy.src)
                        && owners[1].matches(&copy.dst)
                }
                (
                    Kind::Copy {
                        owners,
                        operands,
                        flush,
                        origin,
                    },
                    Op::Copy {
                        src,
                        dst,
                        origin: current,
                    },
                ) => {
                    entry.gate.is_none()
                        && *origin == current.stat_index()
                        && owners[0].as_ptr() == Arc::as_ptr(&src.buffer)
                        && owners[1].as_ptr() == Arc::as_ptr(&dst.buffer)
                        && *operands
                            == [
                                src.buffer.handle.as_raw(),
                                src.offset,
                                dst.buffer.handle.as_raw(),
                                dst.offset,
                                src.len,
                            ]
                        && flush_or_disjoint(&mut pending, *flush, op)
                }
                (
                    Kind::Fill {
                        owner,
                        operands,
                        flush,
                    },
                    Op::Fill { dst, word },
                ) => {
                    entry.gate.is_none()
                        && owner.as_ptr() == Arc::as_ptr(&dst.buffer)
                        && *operands
                            == [
                                dst.buffer.handle.as_raw(),
                                dst.offset,
                                dst.len,
                                u64::from(*word),
                            ]
                        && flush_or_disjoint(&mut pending, *flush, op)
                }
                _ => false,
            };
            if !valid {
                return Some(24);
            }
        }
        if scope
            .iter()
            .zip(&self.entry)
            .any(|(now, old)| now & !old != 0)
        {
            return Some(23);
        }
        None
    }
}

fn gate(entry: Entry<'_>) -> Option<usize> {
    match entry.op {
        Op::Compare(compare) => Some(compare.gate_identity()),
        Op::Launch(_) => entry.gate.map(|gate| gate as *const _ as usize),
        _ => None,
    }
}

fn flush_or_disjoint(pending: &mut Writes, flush: bool, op: &Op) -> bool {
    if flush {
        pending.clear();
        true
    } else {
        !pending.touches(op)
    }
}

pub(super) fn entry_scope(ctx: &Context, entry: Entry<'_>, out: &mut [u64; 4]) -> bool {
    let writers = plan::shaders(&ctx.caps) | P::ALL_TRANSFER;
    let readers = writers | P::VERTEX_ATTRIBUTE_INPUT | P::INDEX_INPUT | P::DRAW_INDIRECT;
    let mut writes = false;
    buffers::visit(entry.op, |span, scope| {
        writes |= scope.write;
        out[0] |= (if scope.write {
            readers
                | if span.buffer.conditional {
                    P::CONDITIONAL_RENDERING_EXT
                } else {
                    P::empty()
                }
        } else {
            writers
        })
        .as_raw();
        out[1] |= (if scope.write {
            A::MEMORY_READ | A::MEMORY_WRITE
        } else {
            A::MEMORY_WRITE
        })
        .as_raw();
        out[2] |= scope.stages.as_raw();
        out[3] |= scope.access.as_raw();
    });
    if matches!(entry.op, Op::Launch(launch) if launch.draw().is_some()) && entry.gate.is_some() {
        out[0] |= writers.as_raw();
        out[1] |= A::MEMORY_WRITE.as_raw();
        out[2] |= P::COMPUTE_SHADER.as_raw();
        out[3] |= A::SHADER_STORAGE_READ.as_raw();
    }
    writes
}
