mod encode;
mod ordered;
pub(crate) mod probe;
mod raw;
pub(crate) mod storage;
pub(crate) mod window_trace;
use crate::surface::{Surface, Transfer};
use crate::{
    Error,
    allocation::{Buffer, Span},
    commands::{Op, Recording},
    context::Context,
    hazards::{Hazards, Ranges},
    map::{Mapping, Maps},
};
use ash::vk;
use encode::record_op;
pub use ordered::{AccessPoint, AliasTransfer, LaunchMaterials, PhysicalAccess};
pub(crate) use ordered::{Positioned, note};
pub use raw::RawProducer;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone)]
pub struct Program(pub(crate) Arc<Compiled>);
impl Program {
    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.0
            .source
            .mappings
            .iter()
            .any(|mapping| mapping.referred_by(query))
            || self
                .texture_import_candidates()
                .any(|image| query.surface(image))
            || self.access_points().iter().any(|point| {
                point
                    .physical
                    .iter()
                    .any(|access| query.physical(access.address, access.size))
                    || point
                        .materials
                        .iter()
                        .any(|material| query.material(material))
            })
    }

    pub fn texture_writes(&self) -> &[crate::TextureAccess] {
        &self.0.source.publication.writes
    }
    pub fn texture_surfaces(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.publication;
        publication
            .local
            .iter()
            .chain(publication.materials.iter().flat_map(|m| m.iter()))
    }
    /// Candidate inventory for pre-cut guarded input imports. Residency
    /// dependencies for ordered slots come from the linked material, not here.
    pub fn texture_import_candidates(&self) -> impl Iterator<Item = &Surface> {
        let publication = &self.0.source.publication;
        publication
            .local
            .iter()
            .chain(publication.import_materials.iter().flat_map(|m| m.iter()))
    }
    pub fn access_points(&self) -> &[AccessPoint] {
        &self.0.source.points
    }
    /// Retaining the weak owner prevents identity reuse without retaining the GPU resources.
    pub fn lifetime_key(&self) -> (u64, std::sync::Weak<dyn Send + Sync>) {
        (
            Arc::as_ptr(&self.0) as usize as u64,
            Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }
    pub fn buffer_accesses(&self) -> &[crate::BufferAccess] {
        &self.0.source.accesses
    }
    pub fn native_commands(&self) -> usize {
        self.0.source.ops.len()
    }

    pub fn needs_materials(&self) -> bool {
        self.0.encoding.is_none()
    }
}

struct Source {
    ops: Vec<Op>,
    publication: ordered::Publication,
    points: Vec<AccessPoint>,
    accesses: Vec<crate::BufferAccess>,
    mappings: Vec<Arc<Mapping>>,
    timestamp_count: u32,
    window_extent: Option<[u32; 2]>,
    late_launches: Vec<usize>,
}

pub(crate) struct Compiled {
    source: Arc<Source>,
    _bridges: Vec<(usize, Vec<Op>)>,
    _launches: Vec<Op>,
    late: Option<Box<ordered::Encodings>>,
    encoding: Option<Encoding>,
    pub ctx: Arc<Context>,
    checked: AtomicU64,
}

pub(crate) struct Encoding {
    pub has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: Option<crate::timestamp::Batch>,
    pool: vk::CommandPool,
    pub cmd: vk::CommandBuffer,
    writes: Vec<Surface>,
    pub(crate) window_writes: window_trace::Writes,
}
impl Drop for Compiled {
    fn drop(&mut self) {
        if let Some(encoding) = &self.encoding {
            self.ctx
                .retire_program_storage((encoding.pool, encoding.cmd))
        }
    }
}
const TRANSFER: vk::PipelineStageFlags2 = vk::PipelineStageFlags2::ALL_TRANSFER;
fn rw() -> vk::AccessFlags2 {
    vk::AccessFlags2::TRANSFER_READ | vk::AccessFlags2::TRANSFER_WRITE
}

impl Encoding {
    pub fn has_timestamps(&self) -> bool {
        self.timestamps.is_some()
    }

    pub fn has_scene(&self) -> bool {
        !self.scene.is_empty()
    }

    pub fn claim_scene(&self) -> Result<(), Error> {
        for scene in &self.scene {
            scene.claim()?;
        }
        Ok(())
    }

    pub fn accepted(&self, value: u64) {
        for scene in &self.scene {
            scene.accepted(value);
        }
        for target in &self.writes {
            target.0.writer.store(value, Ordering::Release)
        }
    }
}

impl Compiled {
    pub fn encoding(&self) -> Result<&Encoding, Error> {
        self.encoding
            .as_ref()
            .ok_or(Error::Invalid("native program has unresolved materials"))
    }

    pub fn validate(&self, maps: &Maps) -> Result<(), Error> {
        if self.checked.load(Ordering::Relaxed) != maps.revision {
            if self.source.mappings.iter().any(|m| !maps.current(m)) {
                return Err(Error::StaleMapping);
            }
            self.checked.store(maps.revision, Ordering::Relaxed);
        }
        Ok(())
    }
    pub fn finish(
        r: Recording,
        clock: Option<&crate::timestamp::Clock>,
        window_extent: Option<[u32; 2]>,
    ) -> Result<Program, Error> {
        let (points, publication, late_launches) = ordered::collect(&r.ops, r.physical);
        let source = Arc::new(Source {
            ops: r.ops,
            publication,
            points,
            accesses: r.footprint.seal(),
            mappings: r.used.into_values().collect(),
            timestamp_count: r.timestamp_count,
            window_extent,
            late_launches,
        });
        if !source.late_launches.is_empty() {
            return Ok(Program(Arc::new(Self {
                source,
                _bridges: Vec::new(),
                _launches: Vec::new(),
                late: Some(Box::default()),
                encoding: None,
                ctx: r.ctx,
                checked: AtomicU64::new(r.revision),
            })));
        }
        Self::build(&r.ctx, source, Vec::new(), Vec::new(), r.revision, clock)
    }

    fn build(
        ctx: &Arc<Context>,
        source: Arc<Source>,
        bridges: Vec<(usize, Vec<Op>)>,
        replacements: Vec<Op>,
        revision: u64,
        clock: Option<&crate::timestamp::Clock>,
    ) -> Result<Program, Error> {
        let timestamps = if source.timestamp_count == 0 {
            None
        } else {
            let clock = clock.ok_or(Error::Invalid("NVN timestamp clock not installed"))?;
            Some(crate::timestamp::Batch::new(
                &clock.engine,
                source.timestamp_count,
            )?)
        };
        let (pool, cmd) = ctx.program_storage()?;
        let record = || -> Result<_, Error> {
            let mut buffers = HashMap::<vk::Buffer, (Arc<Buffer>, Ranges)>::new();
            let mut writes = HashMap::new();
            let mut launches = false;
            let mut scene_ops = Vec::new();
            let mut window_writes = window_trace::Writes::default();
            for (seq, op) in ordered::interleaved(&source, &bridges, &replacements).enumerate() {
                if let Some(extent) = source.window_extent {
                    window_writes.record(extent, seq, op);
                }
                let mut add = |s: &Span| {
                    buffers
                        .entry(s.buffer.handle)
                        .or_insert_with(|| (s.buffer.clone(), Ranges::default()))
                        .1
                        .insert(s.offset, s.offset + s.len)
                };
                match op {
                    Op::Timestamp(t) => add(&t.dst),
                    Op::Scene(scene) => {
                        scene.spans(add);
                        scene.images(|s, _, write| {
                            if write {
                                writes.entry(s.0.handle).or_insert_with(|| s.clone());
                            }
                        });
                        scene_ops.push(scene.clone());
                    }
                    Op::TileTransfer(t) => {
                        let s = t.image();
                        if t.to_image() {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        }
                    }
                    Op::ReadBlocks(r) => add(&r.target),
                    Op::Astc(d) => {
                        d.spans(add);
                        writes
                            .entry(d.image().0.handle)
                            .or_insert_with(|| d.image().clone());
                    }
                    Op::CopyImage(c) => {
                        writes
                            .entry(c.dst.0.handle)
                            .or_insert_with(|| c.dst.clone());
                    }
                    Op::Regions(r) => {
                        add(&r.buffer);
                        if !r.read {
                            writes
                                .entry(r.image.0.handle)
                                .or_insert_with(|| r.image.clone());
                        }
                    }
                    Op::Clear(c) => {
                        let s = c.view.surface();
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    }
                    Op::ClearTexture(c) => {
                        let s = &c.surface;
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    }
                    Op::Launch(l) => {
                        l.spans(|s, _| add(s));
                        l.written_images(|s| {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        });
                        launches = true;
                    }
                    Op::Copy { src, dst } => {
                        add(src);
                        add(dst)
                    }
                    Op::Fill { dst, .. } | Op::HostRead(dst) => add(dst),
                    Op::InitializeImage(_) => {}
                    Op::UploadImage(up) => {
                        add(&up.source);
                        writes
                            .entry(up.target.0.handle)
                            .or_insert_with(|| up.target.clone());
                    }
                    Op::Image(copy) => {
                        add(&copy.buffer);
                        if copy.transfer != Transfer::Read {
                            writes
                                .entry(copy.surface.0.handle)
                                .or_insert_with(|| copy.surface.clone());
                        }
                    }
                    Op::Barrier => {}
                }
            }
            let mut entry = Vec::new();
            for (_, (buffer, ranges)) in buffers {
                for (a, b) in ranges.into_iter() {
                    entry.push(
                        vk::BufferMemoryBarrier2::default()
                            .buffer(buffer.handle)
                            .offset(a)
                            .size(b - a)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                            .src_access_mask(
                                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
                            )
                            .dst_stage_mask(if !launches {
                                TRANSFER
                            } else {
                                vk::PipelineStageFlags2::ALL_COMMANDS
                            })
                            .dst_access_mask(if !launches {
                                rw()
                            } else {
                                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
                            }),
                    );
                }
            }
            unsafe {
                ctx.vk.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default().flags(if scene_ops.is_empty() {
                        vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
                    } else {
                        vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
                    }),
                )?;
                if !entry.is_empty() {
                    ctx.vk.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().buffer_memory_barriers(&entry),
                    );
                }
            }
            let mut seen = Hazards::default();
            let mut images = HashMap::new();
            if let Some(batch) = &timestamps {
                batch.begin(cmd);
            }
            let mut active: Option<&crate::Samples> = None;
            for op in ordered::interleaved(&source, &bridges, &replacements) {
                let next = match op {
                    Op::Launch(l) => l.samples.as_ref(),
                    _ => None,
                };
                if let Some(prior) = active
                    && !next.is_some_and(|s| s.same(prior))
                {
                    prior.end(cmd);
                    active = None;
                }
                if let Some(samples) = next
                    && active.is_none()
                {
                    samples.begin(cmd);
                    active = Some(samples);
                }
                record_op(ctx, cmd, op, &mut seen, &mut images, timestamps.as_ref())?;
            }
            if let Some(prior) = active {
                prior.end(cmd);
            }
            unsafe { ctx.vk.end_command_buffer(cmd) }?;
            Ok((
                cmd,
                writes.into_values().collect(),
                launches,
                scene_ops,
                window_writes,
            ))
        };
        let (cmd, writes, launches, scene, window_writes) = match record() {
            Ok(v) => v,
            Err(e) => {
                unsafe { ctx.vk.destroy_command_pool(pool, None) };
                return Err(e);
            }
        };
        Ok(Program(Arc::new(Self {
            source,
            _bridges: bridges,
            _launches: replacements,
            late: None,
            encoding: Some(Encoding {
                has_shaders: launches || !scene.is_empty(),
                scene,
                timestamps,
                pool,
                cmd,
                writes,
                window_writes,
            }),
            ctx: ctx.clone(),
            checked: AtomicU64::new(revision),
        })))
    }
}
