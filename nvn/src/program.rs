mod encode;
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
    pub fn texture_accesses(&self) -> &[crate::TextureAccess] {
        &self.0.texture_accesses
    }
    /// Retaining the weak owner prevents identity reuse without retaining the GPU resources.
    pub fn lifetime_key(&self) -> (u64, std::sync::Weak<dyn Send + Sync>) {
        (
            Arc::as_ptr(&self.0) as usize as u64,
            Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }
    pub fn buffer_accesses(&self) -> &[crate::BufferAccess] {
        &self.0.accesses
    }
    pub fn native_commands(&self) -> usize {
        self.0.commands
    }
}
pub(crate) struct Compiled {
    texture_accesses: Vec<crate::TextureAccess>,
    pub has_shaders: bool,
    _launches: Vec<Arc<crate::execute::Launch>>,
    _clears: Vec<Arc<crate::clear::Clear>>,
    _decodes: Vec<Arc<crate::astc::Decode>>,
    _tiles: Vec<Arc<crate::tiling::Transfer>>,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    timestamps: Option<crate::timestamp::Batch>,
    pub ctx: Arc<Context>,
    pool: vk::CommandPool,
    pub cmd: vk::CommandBuffer,
    _buffers: Vec<Arc<Buffer>>,
    _surfaces: Vec<Surface>,
    writes: Vec<Surface>,
    mappings: Vec<Arc<Mapping>>,
    checked: AtomicU64,
    commands: usize,
    accesses: Vec<crate::BufferAccess>,
}
impl Drop for Compiled {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_command_pool(self.pool, None) }
    }
}
const TRANSFER: vk::PipelineStageFlags2 = vk::PipelineStageFlags2::ALL_TRANSFER;
fn rw() -> vk::AccessFlags2 {
    vk::AccessFlags2::TRANSFER_READ | vk::AccessFlags2::TRANSFER_WRITE
}

impl Compiled {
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
    pub fn validate(&self, maps: &Maps) -> Result<(), Error> {
        if self.checked.load(Ordering::Relaxed) != maps.revision {
            if self.mappings.iter().any(|m| !maps.current(m)) {
                return Err(Error::StaleMapping);
            }
            self.checked.store(maps.revision, Ordering::Relaxed);
        }
        Ok(())
    }
    pub fn finish(r: Recording, clock: Option<&crate::timestamp::Clock>) -> Result<Program, Error> {
        let ctx = &r.ctx;
        let timestamps = if r.timestamp_count == 0 {
            None
        } else {
            let clock = clock.ok_or(Error::Invalid("NVN timestamp clock not installed"))?;
            Some(crate::timestamp::Batch::new(
                &clock.engine,
                r.timestamp_count,
            )?)
        };
        let pool = unsafe {
            ctx.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let record = || -> Result<_, Error> {
            let cmd = unsafe {
                ctx.vk.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }?[0];
            let mut buffers = HashMap::<vk::Buffer, (Arc<Buffer>, Ranges)>::new();
            let mut surfaces = HashMap::new();
            let mut writes = HashMap::new();
            let mut footprint = crate::image_footprint::ImageFootprint::default();
            let mut launches = Vec::new();
            let mut clears = Vec::new();
            let mut decodes = Vec::new();
            let mut tiles = Vec::new();
            let mut scene_ops = Vec::new();
            for op in &r.ops {
                footprint.op(op);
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
                            (if write { &mut writes } else { &mut surfaces })
                                .entry(s.0.handle)
                                .or_insert_with(|| s.clone());
                        });
                        scene_ops.push(scene.clone());
                    }
                    Op::TileTransfer(t) => {
                        let s = t.image();
                        if t.to_image() {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        }
                        tiles.push(t.clone());
                    }
                    Op::Astc(d) => {
                        d.spans(add);
                        writes
                            .entry(d.image().0.handle)
                            .or_insert_with(|| d.image().clone());
                        decodes.push(d.clone());
                    }
                    Op::CopyImage(c) => {
                        surfaces
                            .entry(c.src.0.handle)
                            .or_insert_with(|| c.src.clone());
                        writes
                            .entry(c.dst.0.handle)
                            .or_insert_with(|| c.dst.clone());
                    }
                    Op::Regions(r) => {
                        add(&r.buffer);
                        (if r.read { &mut surfaces } else { &mut writes })
                            .entry(r.image.0.handle)
                            .or_insert_with(|| r.image.clone());
                    }
                    Op::Clear(c) => {
                        let s = c.view.surface();
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        clears.push(c.clone());
                    }
                    Op::Launch(l) => {
                        l.spans(|s, _| add(s));
                        l.images(|s, w| {
                            (if w { &mut writes } else { &mut surfaces })
                                .entry(s.0.handle)
                                .or_insert_with(|| s.clone());
                        });
                        launches.push(l.clone());
                    }
                    Op::Copy { src, dst } => {
                        add(src);
                        add(dst)
                    }
                    Op::Fill { dst, .. } | Op::HostRead(dst) => add(dst),
                    Op::InitializeImage(surface) => {
                        surfaces
                            .entry(surface.0.handle)
                            .or_insert_with(|| surface.clone());
                    }
                    Op::UploadImage(up) => {
                        add(&up.source);
                        writes
                            .entry(up.target.0.handle)
                            .or_insert_with(|| up.target.clone());
                    }
                    Op::Image(copy) => {
                        add(&copy.buffer);
                        (if copy.transfer == Transfer::Read {
                            &mut surfaces
                        } else {
                            &mut writes
                        })
                        .entry(copy.surface.0.handle)
                        .or_insert_with(|| copy.surface.clone());
                    }
                    Op::Barrier => {}
                }
            }
            let mut keep = Vec::with_capacity(buffers.len());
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
                            .dst_stage_mask(if launches.is_empty() {
                                TRANSFER
                            } else {
                                vk::PipelineStageFlags2::ALL_COMMANDS
                            })
                            .dst_access_mask(if launches.is_empty() {
                                rw()
                            } else {
                                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
                            }),
                    );
                }
                keep.push(buffer);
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
            for op in &r.ops {
                record_op(ctx, cmd, op, &mut seen, &mut images, timestamps.as_ref())?;
            }
            unsafe { ctx.vk.end_command_buffer(cmd) }?;
            Ok((
                cmd,
                keep,
                surfaces.into_values().collect(),
                writes.into_values().collect(),
                launches,
                clears,
                decodes,
                tiles,
                scene_ops,
                footprint.finish(),
            ))
        };
        let (
            cmd,
            keep,
            surfaces,
            writes,
            launches,
            clears,
            decodes,
            tiles,
            scene,
            texture_accesses,
        ) = match record() {
            Ok(v) => v,
            Err(e) => {
                unsafe { ctx.vk.destroy_command_pool(pool, None) };
                return Err(e);
            }
        };
        Ok(Program(Arc::new(Self {
            texture_accesses,
            has_shaders: !launches.is_empty() || !scene.is_empty(),
            _launches: launches,
            _clears: clears,
            _decodes: decodes,
            _tiles: tiles,
            scene,
            timestamps,
            ctx: ctx.clone(),
            pool,
            cmd,
            _buffers: keep,
            _surfaces: surfaces,
            writes,
            mappings: r.used.into_values().collect(),
            checked: AtomicU64::new(r.revision),
            commands: r.ops.len(),
            accesses: r.footprint.seal(),
        })))
    }
}
