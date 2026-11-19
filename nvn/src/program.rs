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
    pub has_shaders: bool,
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
            for op in &r.ops {
                let mut add = |s: &Span| {
                    buffers
                        .entry(s.buffer.handle)
                        .or_insert_with(|| (s.buffer.clone(), Ranges::default()))
                        .1
                        .insert(s.offset, s.offset + s.len)
                };
                match op {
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
                            .src_stage_mask(TRANSFER)
                            .src_access_mask(rw())
                            .dst_stage_mask(TRANSFER)
                            .dst_access_mask(rw()),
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
            ))
        };
        let (cmd, keep, surfaces, writes) = match record() {
            Ok(v) => v,
            Err(e) => {
                unsafe { ctx.vk.destroy_command_pool(pool, None) };
                return Err(e);
            }
        };
        Ok(Program(Arc::new(Self {
            has_shaders: false,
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
        Op::Copy { src, dst } => seen.conflicts(src, false) || seen.conflicts(dst, true),
        Op::Fill { dst, .. } => seen.conflicts(dst, true),
        Op::Image(copy) => seen.conflicts(&copy.buffer, copy.transfer == Transfer::Read),
        Op::UploadImage(up) => seen.conflicts(&up.source, false),
        _ => false,
    };
    if conflict {
        dependency(ctx, cmd, TRANSFER, TRANSFER, rw(), rw());
        seen.clear()
    }
    match op {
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
