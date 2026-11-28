//! Current operand admission identifies only the native structure that can change.
use super::super::stream::Entry;
use super::{gates, identity::Identity, images::Images};
use crate::{
    allocation::Buffer,
    commands::Op,
    context::Context,
    execute::{DispatchIdentity, GeneratedIdentity, Launch, NativeDrawIdentity},
    hazards::{BufferScope, Scope},
    samples::Boundary,
};
use ash::vk::{AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Weak},
};

pub(super) enum Kind {
    Draw {
        fixed: Option<Arc<GeneratedIdentity>>,
        count: u32,
        query: super::queries::Query,
        max_draw_count: u32,
        scope: BufferScope,
        counter: usize,
        gate: Option<u32>,
        copy_gate: bool,
        gate_flush: bool,
        flush: bool,
        // The binding owns these canonical roles. Idle tapes keep no Surface.
        images: Images,
    },
    NativeDraw {
        query: super::queries::Query,
        fixed: Box<NativeDrawIdentity>,
        images: Images,
        scope: BufferScope,
        counter: usize,
        gate: Option<u32>,
        copy_gate: bool,
        gate_flush: bool,
        flush: bool,
    },
    Dispatch {
        fixed: DispatchIdentity,
        scope: BufferScope,
        flush: bool,
    },
    Compare {
        gate: u32,
        flush: bool,
    },
    Timestamp((u32, bool)),
    Report((u32, bool), usize),
    Boundary((usize, bool)),
    Barrier([u32; 3]),
    ImageReplica {
        owners: [crate::WeakSurface; 2],
        regions: [crate::TextureRegion; 2],
    },
    Copy {
        owners: [Weak<Buffer>; 2],
        operands: [u64; 5],
        flush: bool,
        origin: usize,
    },
    DynamicCopy {
        len: u64,
        flush: bool,
        origin: usize,
    },
    Fill {
        owner: Weak<Buffer>,
        operands: [u64; 4],
        flush: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Decline {
    Capability,
    Operation,
    Arguments,
    Storage,
    Diagnostic,
    Window,
}

impl Identity {
    pub fn new(
        ctx: &Context,
        entries: &[Entry<'_>],
        sources: Vec<u32>,
        gates: gates::Gates,
        dynamic_indirect: &[usize],
    ) -> Result<Self, Decline> {
        let mut out = Self {
            kinds: Vec::new(),
            draws: Vec::new(),
            native_draws: 0,
            regions: 0,
            record_bytes: 0,
            dispatches: 0,
            replicas: 0,
            sources,
            gates: Vec::new(),
            compares: Vec::new(),
            entry: BufferScope::default(),
            charges: Vec::new(),
        };
        let mut pending = super::super::outputs::Writes::default();
        for (at, entry) in entries.iter().enumerate() {
            let kind = match entry.op {
                Op::Launch(launch) if launch.draw().is_none() => {
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    out.dispatches += 1;
                    Kind::Dispatch {
                        fixed: DispatchIdentity::capture(launch).ok_or(Decline::Arguments)?,
                        scope: launch.buffer_scope(),
                        flush,
                    }
                }
                Op::Launch(launch) => {
                    let native = (dynamic_indirect.binary_search(&at).is_err()
                        || !NativeDrawIdentity::dynamic_supported(launch))
                    .then(|| NativeDrawIdentity::capture(launch))
                    .flatten();
                    if native.is_none() && ctx.generated.is_none() {
                        return Err(Decline::Capability);
                    }
                    if !launch.readonly_storage() {
                        return Err(Decline::Storage);
                    }
                    let flush = pending.touches(entry.op);
                    let gate = gates.slot(at);
                    if gate.is_some() {
                        out.entry.scope.join(Scope::new(
                            P::COMPUTE_SHADER,
                            A::SHADER_STORAGE_READ,
                            false,
                        ));
                    }
                    let copy_gate = gate.is_some_and(|slot| gates.first[slot as usize] == at);
                    let gate_flush =
                        copy_gate && pending.overlaps(&entry.gate.unwrap().read().span);
                    if flush || gate_flush {
                        pending.clear();
                    }
                    let images = Images::capture(launch.image_roles().ok_or(Decline::Arguments)?);
                    if let Some(fixed) = native {
                        out.native_draws += 1;
                        let kind = Kind::NativeDraw {
                            query: Default::default(),
                            fixed: Box::new(fixed),
                            images,
                            scope: launch.buffer_scope(),
                            counter: launch.samples.as_ref().map_or(0, |owner| owner.identity()),
                            gate,
                            copy_gate,
                            gate_flush,
                            flush,
                        };
                        out.entry.join(super::super::buffers::scope(entry.op, None));
                        out.kinds.push(kind);
                        continue;
                    }
                    let shape = launch.generated_shape().ok_or(Decline::Arguments)?;
                    let fixed = launch
                        .generated_identity()
                        .ok_or(Decline::Arguments)?
                        .clone();
                    out.record_bytes += u64::from(shape.stride());
                    out.draws.push(at);
                    Kind::Draw {
                        fixed: Some(fixed),
                        count: 1,
                        query: Default::default(),
                        max_draw_count: launch.generated_draw_count().max(1),
                        scope: launch.buffer_scope(),
                        counter: launch.samples.as_ref().map_or(0, |owner| owner.identity()),
                        gate,
                        copy_gate,
                        gate_flush,
                        flush,
                        images,
                    }
                }
                Op::Compare(comparison) => {
                    debug_assert!(comparison.batchable());
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    let index = gates.slot(at).expect("comparison gate ordinal");
                    Kind::Compare { gate: index, flush }
                }
                Op::Timestamp(report) => {
                    pending.record(entry.op);
                    Kind::Timestamp(report.position())
                }
                Op::SampleReport(owner, report) => {
                    pending.record(entry.op);
                    Kind::Report(report.position(), owner.identity())
                }
                Op::SampleBoundary(owner, boundary) => {
                    pending.record(entry.op);
                    Kind::Boundary((owner.identity(), matches!(boundary, Boundary::Reset)))
                }
                Op::Barrier(barrier) => {
                    if barrier.global_scope() {
                        pending.clear();
                    }
                    Kind::Barrier([
                        barrier.guest_bits().unwrap_or(u32::MAX),
                        barrier.tiled_action().unwrap_or(u32::MAX),
                        u32::from(barrier.global_scope()),
                    ])
                }
                Op::CopyImage(copy) => {
                    out.replicas += 1;
                    Kind::ImageReplica {
                        owners: [copy.src.downgrade(), copy.dst.downgrade()],
                        regions: [copy.from, copy.to],
                    }
                }
                Op::Copy { src, dst, origin } => {
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    let src_addr = src.buffer.address + src.offset;
                    let dst_addr = dst.buffer.address + dst.offset;
                    if src.len != 0
                        && src.len == dst.len
                        && src.len <= 256 * 1024
                        && (src.len | src_addr | dst_addr).is_multiple_of(4)
                        && !src.overlaps(dst)
                    {
                        out.entry.scope.join(Scope::new(
                            P::COMPUTE_SHADER,
                            A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                            true,
                        ));
                        Kind::DynamicCopy {
                            len: src.len,
                            flush,
                            origin: origin.stat_index(),
                        }
                    } else {
                        Kind::Copy {
                            owners: [Arc::downgrade(&src.buffer), Arc::downgrade(&dst.buffer)],
                            operands: [
                                src.buffer.handle.as_raw(),
                                src.offset,
                                dst.buffer.handle.as_raw(),
                                dst.offset,
                                src.len,
                            ],
                            flush,
                            origin: origin.stat_index(),
                        }
                    }
                }
                Op::Fill { dst, word } => {
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    Kind::Fill {
                        owner: Arc::downgrade(&dst.buffer),
                        operands: [
                            dst.buffer.handle.as_raw(),
                            dst.offset,
                            dst.len,
                            u64::from(*word),
                        ],
                        flush,
                    }
                }
                _ => unreachable!("tape key qualified operation shape"),
            };
            out.entry.join(super::super::buffers::scope(entry.op, None));
            out.kinds.push(kind);
        }
        out.gates = gates.first;
        out.compares = super::super::compare_batch::Batch::plan(entries);
        super::regions::form(
            &mut out,
            entries,
            ctx.caps
                .generated_commands
                .map_or(1, |caps| caps.max_sequences),
        );
        super::queries::form(&mut out.kinds, entries);
        for kind in &out.kinds {
            if let Kind::Draw {
                fixed: Some(fixed), ..
            } = kind
            {
                fixed.charges(&mut out.charges);
            }
        }
        for kind in &out.kinds {
            if let Kind::NativeDraw { fixed, .. } = kind {
                fixed.charges(&mut out.charges);
            }
        }
        out.charges.sort_unstable_by_key(|(owner, _)| *owner);
        out.charges.dedup_by_key(|(owner, _)| *owner);
        Ok(out)
    }

    pub fn launch<'a>(&self, entries: &[Entry<'a>], draw: usize) -> &'a Launch {
        match entries[self.draws[draw]].op {
            Op::Launch(launch) => launch,
            _ => unreachable!(),
        }
    }
}

/// Nominate an existing native plan from original scalar shape. Equality and
/// current range qualification stay with the selected retained plan.
pub(super) fn key(
    entries: &[Entry<'_>],
    sources: &[u32],
) -> Result<Option<(u64, gates::Gates)>, Decline> {
    let mut hash = DefaultHasher::new();
    sources.hash(&mut hash);
    let mut gates = gates::Capture::new(entries.len());
    let mut has_draw = false;
    for (at, entry) in entries.iter().enumerate() {
        // Unsupported operations can never have a recorded whole tape.
        // Stop before searching the cache or building partial native owners.
        // Vulkan copies/fills ignore the condition; only the ordinary
        // encoder has a gated transfer action.
        if entry.gate.is_some() && crate::predicate::transfer::is_action(entry.op) {
            return Err(Decline::Operation);
        }
        gates.observe(at, *entry);
        std::mem::discriminant(entry.op).hash(&mut hash);
        entry.gate.is_some().hash(&mut hash);
        match entry.op {
            Op::Launch(launch) => {
                let draw = launch.draw().is_some();
                if !draw && (entry.gate.is_some() || launch.needs_materials()) {
                    return Err(Decline::Operation);
                }
                has_draw |= draw;
                draw.hash(&mut hash);
                (Arc::as_ptr(&launch.generated_pipeline().0) as usize).hash(&mut hash);
                launch
                    .samples
                    .as_ref()
                    .map_or(0, |owner| owner.identity())
                    .hash(&mut hash);
            }
            Op::Timestamp(report) => report.position().hash(&mut hash),
            Op::SampleReport(owner, report) => {
                owner.identity().hash(&mut hash);
                report.position().hash(&mut hash);
            }
            Op::SampleBoundary(owner, boundary) => {
                owner.identity().hash(&mut hash);
                matches!(boundary, Boundary::Reset).hash(&mut hash);
            }
            Op::Copy { src, origin, .. } => {
                src.len.hash(&mut hash);
                origin.stat_index().hash(&mut hash);
            }
            Op::Fill { dst, .. } => dst.len.hash(&mut hash),
            Op::Compare(comparison) => {
                if !comparison.batchable() {
                    return Err(Decline::Diagnostic);
                }
            }
            Op::Barrier(_) => {}
            Op::CopyImage(copy) if copy.retained_replica() => {}
            _ => return Err(Decline::Operation),
        }
    }
    Ok(has_draw.then(|| (hash.finish(), gates.finish())))
}
