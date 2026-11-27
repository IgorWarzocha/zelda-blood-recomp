//! Reuse the recorded partition and native operands. Changed physical ranges
//! still prove every deferred-output dependency at its original operation.
use super::super::{buffers, outputs::Writes, stream::Entry};
use super::{identity::Identity, plan::Kind};
use crate::{commands::Op, execute::GeneratedIdentity, hazards::BufferScope, samples::Boundary};
use ash::vk::Handle;
use std::{collections::HashSet, sync::Arc};

impl Identity {
    pub fn matches(&self, entries: &[Entry<'_>], sources: &[u32]) -> bool {
        self.difference(entries, sources).is_none()
    }

    pub fn difference(&self, entries: &[Entry<'_>], sources: &[u32]) -> Option<usize> {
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
        let mut compares = super::super::compare_batch::Validation::new(&self.compares);
        let mut group: Option<(&Arc<GeneratedIdentity>, BufferScope)> = None;
        for (at, (entry, kind)) in entries.iter().zip(&self.kinds).enumerate() {
            if !compares.check(at, *entry, entries, &pending) {
                return Some(24);
            }
            let op = entry.op;
            let valid = match (kind, op) {
                (
                    Kind::Draw {
                        fixed,
                        max_draw_count,
                        scope,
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
                        group = Some((fixed, *scope));
                    }
                    if launch.draw().is_none()
                        || !launch.readonly_storage()
                        || launch.generated_draw_count() > *max_draw_count
                        || group.is_none_or(|(fixed, _)| !fixed.matches_proof(launch))
                    {
                        return Some(21);
                    }
                    if !group.unwrap().1.covers(launch.buffer_scope()) {
                        return Some(23);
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
                        .image_roles()
                        .is_some_and(|owner| images.matches(owner))
                }
                (
                    Kind::NativeDraw {
                        fixed,
                        images,
                        scope,
                        counter,
                        gate: id,
                        copy_gate,
                        gate_flush,
                        flush,
                        ..
                    },
                    Op::Launch(launch),
                ) => {
                    group = None;
                    if !launch.readonly_storage() || !fixed.matches(launch) {
                        return Some(21);
                    }
                    if !scope.covers(launch.buffer_scope()) {
                        return Some(23);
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
                        .image_roles()
                        .is_some_and(|owner| images.matches(owner))
                }
                (
                    Kind::Dispatch {
                        fixed,
                        scope,
                        flush,
                    },
                    Op::Launch(launch),
                ) => {
                    if entry.gate.is_some() || launch.needs_materials() || !fixed.matches(launch) {
                        return Some(21);
                    }
                    if !scope.covers(launch.buffer_scope()) {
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
            // Launch admission retains every changing scope. Only a matched
            // helper rechecks its fixed-arity current operands.
            if !matches!(op, Op::Launch(_)) && !self.entry.covers(buffers::scope(op, None)) {
                return Some(23);
            }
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
