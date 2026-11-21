//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{Source, encode::record_op, ordered, probe::Marks, window_trace};
use crate::{
    Error,
    allocation::{Buffer, Span},
    commands::Op,
    context::Context,
    hazards::{Hazards, Ranges},
    surface::{Surface, Transfer},
};
use ash::vk;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy)]
pub(super) struct Stream<'a> {
    pub ctx: &'a Context,
    pub source: &'a Source,
    pub bridges: &'a [(usize, Vec<Op>)],
    pub launches: &'a [Op],
}

pub(super) struct Recorded {
    pub writes: Vec<Surface>,
    pub has_shaders: bool,
    pub scene: Vec<Arc<crate::scene::SceneOp>>,
    pub window_writes: window_trace::Writes,
    pub published_reads: u64,
    pub reader_releases: u64,
}

const TRANSFER: vk::PipelineStageFlags2 = vk::PipelineStageFlags2::ALL_TRANSFER;
fn rw() -> vk::AccessFlags2 {
    vk::AccessFlags2::TRANSFER_READ | vk::AccessFlags2::TRANSFER_WRITE
}

#[derive(Default)]
struct Summary {
    writes: HashMap<vk::Image, Surface>,
    published_reads: u64,
    reader_releases: u64,
    has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    window_writes: window_trace::Writes,
}

pub(super) fn record<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    cmd: vk::CommandBuffer,
    timestamps: Option<&crate::timestamp::Batch>,
    marks: Option<Marks>,
) -> Result<Recorded, Error> {
    let one_time = marks.is_some() || streams.clone().any(|s| s.source.metadata().has_scene);
    unsafe {
        ctx.vk.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default().flags(if one_time {
                vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
            } else {
                vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
            }),
        )?;
    }
    if let Some(marks) = marks {
        marks.begin(ctx, cmd);
    }
    let mut summary = Summary::default();
    let mut mark_index = 0;
    for stream in streams {
        stream.record_fragment(cmd, timestamps, marks, &mut mark_index, &mut summary)?;
    }
    unsafe { ctx.vk.end_command_buffer(cmd) }?;
    Ok(Recorded {
        writes: summary.writes.into_values().collect(),
        has_shaders: summary.has_shaders,
        scene: summary.scene,
        window_writes: summary.window_writes,
        published_reads: summary.published_reads,
        reader_releases: summary.reader_releases,
    })
}

impl<'a> Stream<'a> {
    pub fn ops(self) -> impl Iterator<Item = &'a Op> {
        ordered::interleaved(self.source, self.bridges, self.launches)
    }

    fn record_fragment(
        self,
        cmd: vk::CommandBuffer,
        timestamps: Option<&crate::timestamp::Batch>,
        marks: Option<Marks>,
        mark_index: &mut u32,
        summary: &mut Summary,
    ) -> Result<(), Error> {
        let Self { ctx, source, .. } = self;
        let mut buffers = HashMap::<vk::Buffer, (Arc<Buffer>, Ranges)>::new();
        let mut fragment_writes = HashMap::new();
        let writes = &mut fragment_writes;
        let mut has_shaders = false;
        for (seq, op) in self.ops().enumerate() {
            if let Some(extent) = source.window_extent {
                summary.window_writes.record(extent, seq, op);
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
                    summary.scene.push(scene.clone());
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
                    has_shaders = true;
                }
                Op::Copy { src, dst } => {
                    add(src);
                    add(dst)
                }
                Op::Fill { dst, .. } => add(dst),
                Op::HostRead(dst) => add(dst.span()),
                Op::HostRaw(_) => {}
                Op::InitializeImage(image) => {
                    writes
                        .entry(image.0.handle)
                        .or_insert_with(|| image.clone());
                }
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
                        .dst_stage_mask(if !has_shaders {
                            TRANSFER
                        } else {
                            vk::PipelineStageFlags2::ALL_COMMANDS
                        })
                        .dst_access_mask(if !has_shaders {
                            rw()
                        } else {
                            vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
                        }),
                );
            }
        }
        summary.has_shaders |= has_shaders;
        // Keep the original entry dependency and image/sampling state at
        // each fragment boundary even when Vulkan sees one command buffer.
        if !entry.is_empty() {
            unsafe {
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
        for op in self.ops() {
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
            record_op(
                ctx,
                cmd,
                op,
                &mut seen,
                &mut images,
                &mut summary.published_reads,
                timestamps,
                || {
                    if let Some(marks) = marks {
                        marks.mark(ctx, cmd, *mark_index + 1);
                    }
                },
            )?;
            if let Some(marks) = marks {
                *mark_index += 2;
                marks.mark(ctx, cmd, *mark_index);
            }
        }
        if let Some(prior) = active {
            prior.end(cmd);
        }
        // Fused fragments preserve original queue entry dependencies. A
        // preceding fragment in this same command buffer has not reached the
        // final release yet; publish its writes before following fragments.
        let releases = writes
            .values()
            .map(|surface| surface.0.shader_read_release())
            .collect::<Vec<_>>();
        if !releases.is_empty() {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&releases),
                );
            }
        }
        summary.reader_releases += releases.len() as u64;
        summary.writes.extend(fragment_writes);
        Ok(())
    }
}
