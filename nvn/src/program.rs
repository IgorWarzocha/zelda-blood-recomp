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
    pub fn accepted(&self, value: u64) {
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
    pub fn finish(r: Recording) -> Result<Program, Error> {
        let ctx = &r.ctx;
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
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::SIMULTANEOUS_USE),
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
            for op in &r.ops {
                record_op(ctx, cmd, op, &mut seen, &mut images);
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
                footprint.finish(),
            ))
        };
        let (cmd, keep, surfaces, writes, launches, clears, decodes, tiles, texture_accesses) =
            match record() {
                Ok(v) => v,
                Err(e) => {
                    unsafe { ctx.vk.destroy_command_pool(pool, None) };
                    return Err(e);
                }
            };
        Ok(Program(Arc::new(Self {
            texture_accesses,
            has_shaders: !launches.is_empty(),
            _launches: launches,
            _clears: clears,
            _decodes: decodes,
            _tiles: tiles,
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

fn dependency(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    src: vk::PipelineStageFlags2,
    dst: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_access: vk::AccessFlags2,
) {
    let barrier = [vk::MemoryBarrier2::default()
        .src_stage_mask(src)
        .dst_stage_mask(dst)
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().memory_barriers(&barrier),
        )
    }
}

fn record_op(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    op: &Op,
    seen: &mut Hazards,
    images: &mut HashMap<vk::Image, Transfer>,
) {
    let conflict = match op {
        Op::Astc(d) => {
            let mut hit = false;
            d.spans(|s| hit |= seen.conflicts(s, false));
            hit
        }
        Op::Regions(r) => seen.conflicts(&r.buffer, r.read),
        Op::Launch(l) => {
            let mut hit = false;
            l.spans(|s, w| hit |= seen.conflicts(s, w));
            hit
        }
        Op::Copy { src, dst } => seen.conflicts(src, false) || seen.conflicts(dst, true),
        Op::Fill { dst, .. } => seen.conflicts(dst, true),
        Op::Image(copy) => seen.conflicts(&copy.buffer, copy.transfer == Transfer::Read),
        Op::UploadImage(up) => seen.conflicts(&up.source, false),
        _ => false,
    };
    if conflict {
        let all = vk::PipelineStageFlags2::ALL_COMMANDS;
        let memory = vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE;
        dependency(ctx, cmd, all, all, memory, memory);
        seen.clear()
    }
    match op {
        Op::TileTransfer(t) => {
            t.record(cmd);
            images.insert(
                t.image().0.handle,
                if t.to_image() {
                    Transfer::Write
                } else {
                    Transfer::Read
                },
            );
        }
        Op::Astc(d) => {
            d.spans(|s| seen.record(s, false));
            d.record(cmd);
            images.insert(d.image().0.handle, Transfer::Write);
        }
        Op::CopyImage(c) => {
            c.record(cmd);
            images.insert(c.src.0.handle, Transfer::Read);
            images.insert(c.dst.0.handle, Transfer::Write);
        }
        Op::Regions(r) => {
            seen.record(&r.buffer, r.read);
            r.record(cmd);
            images.insert(
                r.image.0.handle,
                if r.read {
                    Transfer::Read
                } else {
                    Transfer::Write
                },
            );
        }
        Op::Clear(c) => {
            let s = c.view.surface();
            s.0.barrier(
                cmd,
                false,
                vk::PipelineStageFlags2::ALL_GRAPHICS,
                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
            );
            images.insert(s.0.handle, Transfer::Write);
            c.encode(cmd);
        }
        Op::Launch(l) => {
            l.spans(|s, w| seen.record(s, w));
            l.images(|s, w| {
                let current = if w { Transfer::Write } else { Transfer::Read };
                if images.insert(s.0.handle, current) != Some(Transfer::Read) || w {
                    s.0.barrier(
                        cmd,
                        false,
                        vk::PipelineStageFlags2::ALL_COMMANDS,
                        if w {
                            vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
                        } else {
                            vk::AccessFlags2::MEMORY_READ
                        },
                    );
                }
            });
            l.encode(cmd);
        }
        Op::InitializeImage(surface) => surface.0.barrier(
            cmd,
            true,
            vk::PipelineStageFlags2::ALL_COMMANDS,
            vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
        ),
        Op::UploadImage(up) => {
            seen.record(&up.source, false);
            up.record(cmd);
            images.insert(up.target.0.handle, Transfer::Write);
        }
        Op::Image(copy) => {
            seen.record(&copy.buffer, copy.transfer == Transfer::Read);
            copy.record(cmd, images.insert(copy.surface.0.handle, copy.transfer));
        }
        Op::Copy { src, dst } => {
            seen.record(src, false);
            seen.record(dst, true);
            let region = [vk::BufferCopy {
                src_offset: src.offset,
                dst_offset: dst.offset,
                size: src.len,
            }];
            unsafe {
                ctx.vk
                    .cmd_copy_buffer(cmd, src.buffer.handle, dst.buffer.handle, &region)
            }
        }
        Op::Fill { dst, word } => {
            seen.record(dst, true);
            unsafe {
                ctx.vk
                    .cmd_fill_buffer(cmd, dst.buffer.handle, dst.offset, dst.len, *word)
            }
        }
        Op::Barrier => {
            let stages = vk::PipelineStageFlags2::ALL_COMMANDS;
            let access = vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE;
            dependency(ctx, cmd, stages, stages, access, access);
            seen.clear()
        }
        Op::HostRead(s) => {
            let release = [vk::BufferMemoryBarrier2::default()
                .buffer(s.buffer.handle)
                .offset(s.offset)
                .size(s.len)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .src_stage_mask(TRANSFER)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                .dst_access_mask(vk::AccessFlags2::HOST_READ)];
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&release),
                )
            }
        }
    }
}
