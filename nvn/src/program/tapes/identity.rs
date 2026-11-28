//! A tape owns its native plan once. Current entries lend operands and reprove
//! only dependencies that changed; no second per-invocation plan is materialised.
use super::super::stream::Entry;
use super::gates;
use crate::{
    allocation::Buffer,
    commands::Op,
    context::Context,
    execute::{DispatchIdentity, GeneratedIdentity, ImageRole, Launch, NativeDrawIdentity},
    hazards::{BufferScope, Scope},
    samples::Boundary,
};
use ash::vk::{AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Weak},
};

pub(super) struct Identity {
    pub kinds: Vec<Kind>,
    pub sources: Vec<u32>,
    pub entry: crate::hazards::BufferScope,
    pub draws: Vec<usize>,
    pub native_draws: u64,
    pub regions: u64,
    pub gates: Vec<usize>,
    pub compares: Vec<super::super::compare_batch::Batch>,
    pub record_bytes: u64,
    pub dispatches: u64,
    pub replicas: u64,
    pub charges: Vec<(usize, u64)>,
}

impl Identity {
    pub fn private_bytes(&self) -> u64 {
        fn vec_bytes<T>(v: &Vec<T>) -> usize {
            v.capacity() * std::mem::size_of::<T>()
        }
        (std::mem::size_of::<Self>()
            + vec_bytes(&self.kinds)
            + vec_bytes(&self.sources)
            + vec_bytes(&self.draws)
            + vec_bytes(&self.gates)
            + vec_bytes(&self.compares)
            + self
                .compares
                .iter()
                .map(|batch| vec_bytes(&batch.rows))
                .sum::<usize>()
            + vec_bytes(&self.charges)) as u64
            + self
                .kinds
                .iter()
                .map(|kind| match kind {
                    Kind::NativeDraw { fixed, images, .. } => fixed.bytes() + images.bytes() as u64,
                    Kind::Draw { images, .. } => images.bytes() as u64,
                    _ => 0,
                })
                .sum::<u64>()
    }

    /// Borrow encoding choices from the actual prior operations at a cold
    /// replacement. One changing draw cannot promote unrelated fixed draws.
    pub fn dynamic_draws(
        &self,
        entries: &[super::super::stream::Entry<'_>],
        out: &mut Vec<usize>,
    ) -> bool {
        if self.kinds.len() != entries.len() {
            return false;
        }
        let mut changed = false;
        let mut indirect_group = None;
        for (at, (kind, entry)) in self.kinds.iter().zip(entries).enumerate() {
            match (kind, entry.op) {
                (Kind::Draw { fixed, .. }, crate::commands::Op::Launch(launch)) => {
                    if let Some(fixed) = fixed {
                        indirect_group = Some(fixed);
                    }
                    if indirect_group
                        .is_some_and(|fixed| fixed.indirect() && fixed.matches_proof(launch))
                        && crate::execute::NativeDrawIdentity::eligible(launch)
                    {
                        out.push(at);
                    }
                }
                (Kind::NativeDraw { fixed, .. }, crate::commands::Op::Launch(launch)) => {
                    indirect_group = None;
                    if fixed.dynamic_operands(launch)
                        && crate::execute::NativeDrawIdentity::dynamic_supported(launch)
                    {
                        out.push(at);
                        changed = true;
                    }
                }
                _ => indirect_group = None,
            }
        }
        changed
    }

    pub fn expired(&self) -> u8 {
        self.kinds.iter().fold(0, |mask, kind| {
            mask | match kind {
                Kind::Draw { fixed, images, .. } => {
                    fixed.as_ref().map_or(0, |fixed| fixed.expired())
                        | (u8::from(images.expired()) << 4)
                }
                Kind::NativeDraw { fixed, images, .. } => {
                    u8::from(!fixed.live() || images.expired()) << 4
                }
                Kind::Dispatch { fixed, .. } => u8::from(!fixed.live()) << 4,
                Kind::Copy { owners, .. } => {
                    u8::from(owners.iter().any(|owner| owner.strong_count() == 0)) << 4
                }
                Kind::Fill { owner, .. } => u8::from(owner.strong_count() == 0) << 4,
                Kind::ImageReplica { owners, .. } => {
                    u8::from(owners.iter().any(|owner| !owner.is_live())) << 4
                }
                _ => 0,
            }
        })
    }
}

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
        form_regions(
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

pub(super) fn feedback(first: &Launch, next: &Launch) -> bool {
    next.image_uses().iter().any(|read| {
        !read.attachment_only
            && first.image_uses().iter().any(|target| {
                target.attachment_only
                    && target.writes()
                    && target.surface.0.handle == read.surface.0.handle
            })
    })
}

/// One native action consumes adjacent compatible original draw records.
fn form_regions(input: &mut Identity, entries: &[Entry<'_>], limit: u32) {
    input.regions = input.draws.len() as u64;
    let mut head = 0;
    for next in 1..input.draws.len() {
        let first = input.draws[head];
        let tail = input.draws[next];
        let Kind::Draw {
            count,
            gate,
            counter,
            ..
        } = &input.kinds[first]
        else {
            unreachable!()
        };
        // Every original non-draw, observation and output dependency remains
        // a cut. Source boundaries alone impose no execution dependency.
        let adjacent = first + *count as usize == tail
            && *count < limit
            && matches!(&input.kinds[tail], Kind::Draw {
                gate: next_gate,
                counter: next_counter,
                copy_gate: false,
                gate_flush: false,
                flush: false,
                ..
            } if next_gate == gate && next_counter == counter);
        let first_launch = input.launch(entries, head);
        let next_launch = input.launch(entries, next);
        if adjacent
            && first_launch
                .generated_identity()
                .unwrap()
                .matches_proof(next_launch)
            && !feedback(first_launch, next_launch)
            && !feedback(next_launch, first_launch)
        {
            // The existing Kind identity retains this partition. A reused
            // tape must match it as well as every current counter and state.
            let next_scope = next_launch.buffer_scope();
            let Kind::Draw { count, scope, .. } = &mut input.kinds[first] else {
                unreachable!()
            };
            *count += 1;
            scope.join(next_scope);
            let Kind::Draw { fixed, count, .. } = &mut input.kinds[tail] else {
                unreachable!()
            };
            *fixed = None;
            *count = 0;
            input.regions -= 1;
        } else {
            head = next;
        }
    }
}

/// A binding wrapper can expire while its original physical image roles survive.
/// Idle tapes retain weak image incarnations, never a Surface or byte authority.
pub(super) struct Images {
    roles: Arc<[ImageRole]>,
}

impl Images {
    pub(super) fn capture(roles: &Arc<[ImageRole]>) -> Self {
        Self {
            roles: roles.clone(),
        }
    }

    pub(super) fn matches(&self, roles: &Arc<[ImageRole]>) -> bool {
        Arc::ptr_eq(&self.roles, roles) || self.roles.as_ref() == roles.as_ref()
    }

    pub(super) fn expired(&self) -> bool {
        self.roles.iter().any(ImageRole::expired)
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of_val(self.roles.as_ref())
    }
}
