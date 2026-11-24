//! Current operand admission identifies only the native structure that can change.
use super::super::{buffers, regions::Entry, stream::Stream};
use crate::{
    Error,
    commands::Op,
    context::Context,
    execute::{GeneratedIdentity, Launch},
    samples::Boundary,
};
use ash::vk::{self, AccessFlags2 as A, Handle, PipelineStageFlags2 as P};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Draw {
        gate: Option<u32>,
        copy_gate: bool,
        gate_flush: bool,
        flush: bool,
        images: Vec<[u64; 4]>,
    },
    Dispatch {
        scope: [u64; 2],
        writes: bool,
        flush: bool,
    },
    Compare {
        gate: u32,
        flush: bool,
        anchor: Option<usize>,
    },
    Timestamp((u32, bool)),
    Report((u32, bool)),
    Boundary(bool),
    Barrier([u32; 3]),
    ImageReplica {
        targets: [u64; 2],
        regions: [crate::TextureRegion; 2],
    },
    Copy {
        operands: [u64; 5],
        flush: bool,
        origin: usize,
    },
    Fill {
        operands: [u64; 4],
        flush: bool,
    },
}

impl Kind {
    /// Copy addresses remain exact native operands, but variants share the same
    /// structural bucket so the owner can distinguish operand churn from eviction.
    fn hash_structure(&self, hash: &mut impl Hasher) {
        match self {
            Self::Copy {
                operands,
                flush,
                origin,
            } => {
                8u32.hash(hash);
                operands[4].hash(hash);
                flush.hash(hash);
                origin.hash(hash);
            }
            Self::Fill { operands, flush } => {
                9u32.hash(hash);
                operands[2].hash(hash);
                flush.hash(hash);
            }
            _ => self.hash(hash),
        }
    }
}

pub(super) struct Draw {
    pub at: usize,
    pub fixed: Arc<GeneratedIdentity>,
}
pub(super) struct Input<'a> {
    pub entries: Vec<Entry<'a>>,
    pub kinds: Vec<Kind>,
    pub draws: Vec<Draw>,
    pub record_bytes: u64,
    pub dispatches: u64,
    pub replicas: u64,
    pub sources: Vec<u32>,
    pub predicates: u32,
    pub precompares: Vec<super::super::compare_batch::Batch>,
    pub entry: [u64; 4],
    pub hash: u64,
    pub published_reads: u64,
    pub seed_images: super::super::seed_images::SeedImages,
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

impl<'a> Input<'a> {
    pub fn new(
        ctx: &Context,
        streams: impl Iterator<Item = Stream<'a>> + Clone,
    ) -> Result<Result<Option<Self>, Decline>, Error> {
        if ctx.generated.is_none() {
            return Ok(Err(Decline::Capability));
        }
        if streams.clone().any(|s| s.source.window_extent.is_some()) {
            return Ok(Err(Decline::Window));
        }
        if streams.clone().any(|s| !s.report_cuts.is_empty()) {
            let (mut entries, mut cuts) =
                super::super::observation::report_entries(streams.clone());
            super::super::observation::qualify_report_cuts(&mut entries, &mut cuts, true);
            if !cuts.is_empty() {
                // A whole tape cannot expose an interior host observation.
                // Ordinary recording can reuse independent draw regions around
                // that boundary. A terminal or disqualified demand keeps tape
                // eligibility and the original full-programme boundary.
                return Ok(Err(Decline::Operation));
            }
        }
        let mut sources = Vec::new();
        let mut entries = Vec::new();
        let mut targets = HashMap::new();
        for (source, stream) in streams.enumerate() {
            sources.push(stream.source.timestamp_count);
            for (op, gate) in stream.gated_ops() {
                collect_targets(op, &mut targets);
                entries.push(Entry {
                    source,
                    op,
                    gate,
                    report_cut: false,
                });
            }
        }
        // An early shader read can name a fixed attachment first bound later.
        // Interpret uses only once the first-seen target map is complete.
        let mut out = Self {
            entries,
            kinds: Vec::new(),
            draws: Vec::new(),
            record_bytes: 0,
            dispatches: 0,
            replicas: 0,
            sources,
            predicates: 0,
            precompares: Vec::new(),
            entry: [0; 4],
            hash: 0,
            published_reads: 0,
            seed_images: Default::default(),
        };
        let mut gates = HashMap::new();
        let mut produced = HashSet::new();
        let mut pending = super::super::outputs::Writes::default();
        let shaders = shaders(&ctx.caps);
        let writers = shaders | P::ALL_TRANSFER;
        let readers = writers | P::VERTEX_ATTRIBUTE_INPUT | P::INDEX_INPUT | P::DRAW_INDIRECT;
        for (at, entry) in out.entries.iter().enumerate() {
            // Fixed tape transfers are Vulkan copies/fills, which ignore a
            // condition. The ordinary encoder executes these with a shader.
            if entry.gate.is_some() && crate::predicate::transfer::is_action(entry.op) {
                return Ok(Err(Decline::Operation));
            }
            buffers::visit(entry.op, |span, scope| {
                let extra = if span.buffer.conditional {
                    P::CONDITIONAL_RENDERING_EXT
                } else {
                    P::empty()
                };
                out.entry[0] |= (if scope.write {
                    readers | extra
                } else {
                    writers
                })
                .as_raw();
                out.entry[1] |= (if scope.write {
                    A::MEMORY_READ | A::MEMORY_WRITE
                } else {
                    A::MEMORY_WRITE
                })
                .as_raw();
                out.entry[2] |= scope.stages.as_raw();
                out.entry[3] |= scope.access.as_raw();
            });
            let kind = match entry.op {
                Op::Launch(launch) if launch.draw().is_none() => {
                    if entry.gate.is_some() || launch.needs_materials() {
                        return Ok(Err(Decline::Operation));
                    }
                    let mut scope = [0; 2];
                    let mut writes = false;
                    for use_ in launch.buffer_uses() {
                        scope[0] |= use_.scope.stages.as_raw();
                        scope[1] |= use_.scope.access.as_raw();
                        writes |= use_.scope.write;
                    }
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    for use_ in launch.image_uses() {
                        out.seed_images.add(&use_.surface);
                    }
                    out.dispatches += 1;
                    Kind::Dispatch {
                        scope,
                        writes,
                        flush,
                    }
                }
                Op::Launch(launch) => {
                    let Some(shape) = launch.generated_shape() else {
                        return Ok(Err(Decline::Arguments));
                    };
                    if launch.buffer_uses().iter().any(|u| u.scope.write)
                        || launch
                            .image_uses()
                            .iter()
                            .any(|u| !u.attachment_only && u.writes())
                    {
                        return Ok(Err(Decline::Storage));
                    }
                    let flush = pending.touches(entry.op);
                    let (gate, copy_gate) = if let Some(gate) = entry.gate {
                        let key = gate as *const _ as usize;
                        let next = gates.len() as u32;
                        let index = *gates.entry(key).or_insert(next);
                        out.entry[0] |= writers.as_raw();
                        out.entry[1] |= A::MEMORY_WRITE.as_raw();
                        out.entry[2] |= P::COMPUTE_SHADER.as_raw();
                        out.entry[3] |= A::SHADER_STORAGE_READ.as_raw();
                        (Some(index), produced.insert(key))
                    } else {
                        (None, false)
                    };
                    let gate_flush =
                        copy_gate && pending.overlaps(&entry.gate.unwrap().read().span);
                    if flush || gate_flush {
                        pending.clear();
                    }
                    let mut images = Vec::new();
                    for u in launch.image_uses() {
                        out.seed_images.add(&u.surface);
                        if let Some(target) = targets.get(&u.surface.0.handle) {
                            images.push([
                                *target,
                                u.stages.as_raw(),
                                u.access.as_raw(),
                                u64::from(u.shader_read)
                                    | u64::from(u.attachment_only) << 1
                                    | u64::from(u.guest_write) << 2,
                            ]);
                        } else if u.shader_read {
                            out.published_reads += 1;
                        } else {
                            return Ok(Err(Decline::Storage));
                        }
                    }
                    images.sort_unstable();
                    let Some(fixed) = launch.generated_identity() else {
                        return Ok(Err(Decline::Arguments));
                    };
                    out.record_bytes += u64::from(shape.stride());
                    out.draws.push(Draw {
                        at,
                        fixed: fixed.clone(),
                    });
                    Kind::Draw {
                        gate,
                        copy_gate,
                        gate_flush,
                        flush,
                        images,
                    }
                }
                Op::Compare(comparison) => {
                    if comparison.tape_words(0).is_none() {
                        return Ok(Err(Decline::Diagnostic));
                    }
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    let key = comparison.gate_identity();
                    let next = gates.len() as u32;
                    let index = *gates.entry(key).or_insert(next);
                    produced.insert(key);
                    Kind::Compare {
                        gate: index,
                        flush,
                        anchor: None,
                    }
                }
                Op::Timestamp(report) => {
                    pending.record(entry.op);
                    Kind::Timestamp(report.position())
                }
                Op::SampleReport(_, report) => {
                    pending.record(entry.op);
                    Kind::Report(report.position())
                }
                Op::SampleBoundary(_, boundary) => {
                    pending.record(entry.op);
                    Kind::Boundary(matches!(boundary, Boundary::Reset))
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
                Op::CopyImage(copy) if copy.retained_replica() => {
                    out.replicas += 1;
                    out.seed_images.add(&copy.src);
                    out.seed_images.add(&copy.dst);
                    Kind::ImageReplica {
                        targets: [targets[&copy.src.0.handle], targets[&copy.dst.0.handle]],
                        regions: [copy.from, copy.to],
                    }
                }
                Op::Copy { src, dst, origin } => {
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    Kind::Copy {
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
                Op::Fill { dst, word } => {
                    let flush = pending.touches(entry.op);
                    if flush {
                        pending.clear();
                    }
                    Kind::Fill {
                        operands: [
                            dst.buffer.handle.as_raw(),
                            dst.offset,
                            dst.len,
                            u64::from(*word),
                        ],
                        flush,
                    }
                }
                _ => return Ok(Err(Decline::Operation)),
            };
            out.kinds.push(kind);
        }
        if out.draws.is_empty() {
            return Ok(Ok(None));
        }
        out.predicates = gates.len() as u32;
        super::compares::plan(&mut out);
        let mut hash = DefaultHasher::new();
        out.sources.hash(&mut hash);
        for kind in &out.kinds {
            kind.hash_structure(&mut hash);
        }
        for draw in &out.draws {
            let launch = match out.entries[draw.at].op {
                Op::Launch(launch) => launch,
                _ => unreachable!(),
            };
            (std::sync::Arc::as_ptr(&launch.generated_pipeline().0) as usize).hash(&mut hash);
        }
        out.hash = hash.finish();
        Ok(Ok(Some(out)))
    }

    pub fn launch(&self, draw: usize) -> &'a Launch {
        match self.entries[self.draws[draw].at].op {
            Op::Launch(launch) => launch,
            _ => unreachable!(),
        }
    }

    pub fn pack(&self, draw: usize, row: &mut Vec<u8>) -> Result<(), Error> {
        self.launch(draw).append_generated(row)
    }
}

fn collect_targets(op: &Op, targets: &mut HashMap<vk::Image, u64>) {
    let mut note = |surface: &crate::Surface| {
        let next = targets.len() as u64;
        targets.entry(surface.0.handle).or_insert(next);
    };
    match op {
        Op::Launch(launch) => match launch.draw() {
            Some(draw) => draw.targets().for_each(|view| note(view.surface())),
            None => launch
                .image_uses()
                .iter()
                .for_each(|usage| note(&usage.surface)),
        },
        Op::CopyImage(copy) if copy.retained_replica() => {
            note(&copy.src);
            note(&copy.dst);
        }
        _ => {}
    }
}

fn shaders(caps: &crate::GpuCaps) -> P {
    let mut stages = P::VERTEX_SHADER | P::FRAGMENT_SHADER | P::COMPUTE_SHADER;
    if caps.core.geometry_shader != 0 {
        stages |= P::GEOMETRY_SHADER;
    }
    if caps.core.tessellation_shader != 0 {
        stages |= P::TESSELLATION_CONTROL_SHADER | P::TESSELLATION_EVALUATION_SHADER;
    }
    if caps.mesh_shader {
        stages |= P::MESH_SHADER_EXT;
    }
    if caps.task_shader {
        stages |= P::TASK_SHADER_EXT;
    }
    stages
}
