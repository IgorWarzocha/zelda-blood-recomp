//! Record the original ordered stream into its physical command chain.
use super::{Prepared, Recorded, Stream, commands, commands::Chain, tapes, tiling};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{BufferScope, Hazards},
    program::{
        buffers, compare_batch, dependencies,
        encode::{FusedClears, record_op},
        images::Images,
        outputs, pass_timing,
        rendering::{Command, Cut, Rendering, same_attachment_view},
        timestamps::Batches,
    },
};
use ash::vk;
use std::{cell::Cell, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::program) enum EntryBarrierMode {
    Normal,
    PublishReadonly,
    SkipReadonly,
}

#[derive(Clone, Copy)]
struct OrderedEncodingOptions {
    tail_host_release: u8, // 0 = inactive, 1 = requested, 2 = emitted inline
    defer_tail_outputs: bool,
    entry_mode: EntryBarrierMode,
}

impl Default for OrderedEncodingOptions {
    fn default() -> Self {
        Self {
            tail_host_release: 0,
            defer_tail_outputs: false,
            entry_mode: EntryBarrierMode::Normal,
        }
    }
}

std::thread_local! {
    static ENCODING_OPTIONS: Cell<OrderedEncodingOptions> = Cell::new(OrderedEncodingOptions::default());
}

struct EncodingOptionsGuard(OrderedEncodingOptions);

impl Drop for EncodingOptionsGuard {
    fn drop(&mut self) {
        ENCODING_OPTIONS.with(|cell| cell.set(self.0));
    }
}

pub(in crate::program) fn with_ordered_encoding<T>(
    tail_host_raw_release: bool,
    defer_tail_outputs: bool,
    entry_mode: EntryBarrierMode,
    f: impl FnOnce() -> T,
) -> (T, bool) {
    let next = OrderedEncodingOptions {
        tail_host_release: u8::from(tail_host_raw_release),
        defer_tail_outputs,
        entry_mode,
    };
    let prev = ENCODING_OPTIONS.with(|cell| cell.replace(next));
    let guard = EncodingOptionsGuard(prev);
    let result = f();
    let emitted = ENCODING_OPTIONS.with(|cell| cell.get().tail_host_release == 2);
    drop(guard);
    (result, emitted)
}

fn take_tail_host_raw_release() -> bool {
    ENCODING_OPTIONS.with(|cell| {
        let mut opts = cell.get();
        if opts.tail_host_release == 1 {
            opts.tail_host_release = 2;
            cell.set(opts);
            true
        } else {
            false
        }
    })
}

fn current_encoding_options() -> OrderedEncodingOptions {
    ENCODING_OPTIONS.with(Cell::get)
}

fn spans_overlap(list: &[(vk::Buffer, u64, u64)], buf: vk::Buffer, start: u64, end: u64) -> bool {
    list.iter()
        .any(|&(b, s, e)| b == buf && start < e && s < end)
}

fn same_draw_target(a: &crate::draw::Draw, b: &crate::draw::Draw) -> bool {
    let same_view = |x: &Option<crate::TextureView>, y: &Option<crate::TextureView>| {
        x.as_ref().map(|v| v.0.handle) == y.as_ref().map(|v| v.0.handle)
    };
    let same_rate = match (&a.rate, &b.rate) {
        (None, None) => true,
        (Some(x), Some(y)) => x.same_plan(y),
        _ => false,
    };
    same_rate
        && a.area == b.area
        && a.colors.same_slots_by(&b.colors, same_view)
        && same_view(&a.depth, &b.depth)
        && same_view(&a.stencil, &b.stencil)
}

fn plan_rp_open_stores(
    entries: &[super::Entry<'_>],
    head_index: usize,
    stop: usize,
) -> Option<crate::output::AttachmentStores> {
    let Op::Launch(head_launch) = entries[head_index].op else {
        return None;
    };
    let head_draw = head_launch.draw()?;
    let mut stores = head_launch.attachment_stores();
    if stores == crate::output::AttachmentStores::default() {
        return Some(stores);
    }
    for entry in &entries[(head_index + 1)..stop] {
        if entry.report_cut {
            break;
        }
        match entry.op {
            Op::Launch(launch) => {
                let Some(draw) = launch.draw() else {
                    break;
                };
                if !same_draw_target(head_draw, draw) {
                    break;
                }
                stores = stores.intersect(launch.attachment_stores());
                if stores == crate::output::AttachmentStores::default() {
                    break;
                }
            }
            Op::Clear(c) if c.layers == 1 => {
                if c.aspects == vk::ImageAspectFlags::COLOR {
                    if let Some(slot) = head_draw
                        .colors
                        .iter()
                        .position(|v| v.as_ref().is_some_and(|v| same_attachment_view(v, &c.view)))
                    {
                        stores.clear_slot(crate::output::AttachmentSlot::Color(slot));
                    }
                } else {
                    if c.aspects.contains(vk::ImageAspectFlags::DEPTH)
                        && head_draw
                            .depth
                            .as_ref()
                            .is_some_and(|v| same_attachment_view(v, &c.view))
                    {
                        stores.clear_slot(crate::output::AttachmentSlot::Depth);
                    }
                    if c.aspects.contains(vk::ImageAspectFlags::STENCIL)
                        && head_draw
                            .stencil
                            .as_ref()
                            .is_some_and(|v| same_attachment_view(v, &c.view))
                    {
                        stores.clear_slot(crate::output::AttachmentSlot::Stencil);
                    }
                }
            }
            Op::ClearTexture(c) => {
                if c.region.aspects == vk::ImageAspectFlags::COLOR {
                    if let Some(slot) = head_draw.colors.iter().position(|v| {
                        v.as_ref()
                            .is_some_and(|v| c.matches_attachment_view(v, head_draw.area))
                    }) {
                        stores.clear_slot(crate::output::AttachmentSlot::Color(slot));
                    }
                } else {
                    if c.region.aspects.contains(vk::ImageAspectFlags::DEPTH)
                        && head_draw
                            .depth
                            .as_ref()
                            .is_some_and(|v| c.matches_attachment_view(v, head_draw.area))
                    {
                        stores.clear_slot(crate::output::AttachmentSlot::Depth);
                    }
                    if c.region.aspects.contains(vk::ImageAspectFlags::STENCIL)
                        && head_draw
                            .stencil
                            .as_ref()
                            .is_some_and(|v| c.matches_attachment_view(v, head_draw.area))
                    {
                        stores.clear_slot(crate::output::AttachmentSlot::Stencil);
                    }
                }
            }
            Op::Copy { .. }
            | Op::Barrier(_)
            | Op::SampleBoundary(..)
            | Op::SampleReport(..)
            | Op::Timestamp(_) => {}
            _ => break,
        }
    }
    Some(stores)
}

/// Scan forward from the first draw of a new render pass and collect indices of
/// unpredicated `Op::Copy` transfers (such as `UpdateUniformBuffer` or
/// `patch_draw_operand`) that have zero buffer hazard with earlier draws in the
/// same-target run, so they can execute once right before `vkCmdBeginRendering`.
/// Returns the exclusive end index of the scanned same-target readonly run so
/// pending `seen` buffer writes can also be pre-acquired before opening the RP.
fn plan_rp_copy_hoists(
    entries: &[super::Entry<'_>],
    head_index: usize,
    stop: usize,
    outputs: &outputs::Pending,
    hoisted: &mut std::collections::VecDeque<usize>,
    need_run_end: bool,
) -> usize {
    let Op::Launch(head_launch) = entries[head_index].op else {
        return head_index + 1;
    };
    let Some(head_draw) = head_launch.draw() else {
        return head_index + 1;
    };
    let has_copy = entries[(head_index + 1)..stop]
        .iter()
        .any(|e| matches!(e.op, Op::Copy { .. }));
    if !has_copy {
        if !need_run_end {
            return head_index + 1;
        }
        let mut run_end = head_index + 1;
        for idx in (head_index + 1)..stop {
            let next = entries[idx];
            if next.report_cut {
                break;
            }
            match next.op {
                Op::Launch(launch) => {
                    if outputs.before(next.op, next.gate).is_some() {
                        break;
                    }
                    let Some(draw) = launch.draw() else {
                        break;
                    };
                    if launch.shader_storage_writes() || !same_draw_target(head_draw, draw) {
                        break;
                    }
                    run_end = idx + 1;
                }
                Op::Clear(c)
                    if next.gate.is_none()
                        && c.layers == 1
                        && outputs.before(next.op, next.gate).is_none() =>
                {
                    run_end = idx + 1;
                }
                Op::SampleBoundary(..) | Op::SampleReport(..) | Op::Timestamp(_) => {
                    run_end = idx + 1;
                }
                _ => break,
            }
        }
        return run_end;
    }
    let mut prior_reads: smallvec::SmallVec<[(vk::Buffer, u64, u64); 32]> =
        smallvec::SmallVec::new();
    let mut prior_writes: smallvec::SmallVec<[(vk::Buffer, u64, u64); 16]> =
        smallvec::SmallVec::new();
    fn record_entry_uses(
        entry: super::Entry<'_>,
        prior_reads: &mut smallvec::SmallVec<[(vk::Buffer, u64, u64); 32]>,
        prior_writes: &mut smallvec::SmallVec<[(vk::Buffer, u64, u64); 16]>,
    ) {
        buffers::visit_execution(
            entry.op,
            entry.gate,
            &mut |span: &crate::allocation::Span, scope: crate::hazards::Scope| {
                let item = (span.buffer.handle, span.offset, span.offset + span.len);
                if scope.write {
                    prior_writes.push(item);
                } else {
                    prior_reads.push(item);
                }
            },
        );
        if let Some(use_) = entry.gate.and_then(|g| g.read_for(entry.op)) {
            let s = &use_.span;
            prior_reads.push((s.buffer.handle, s.offset, s.offset + s.len));
        }
    }
    record_entry_uses(entries[head_index], &mut prior_reads, &mut prior_writes);
    let mut run_end = head_index + 1;
    for idx in (head_index + 1)..stop {
        let next = entries[idx];
        if next.report_cut {
            break;
        }
        match next.op {
            Op::Launch(launch) => {
                if outputs.before(next.op, next.gate).is_some() {
                    break;
                }
                let Some(draw) = launch.draw() else {
                    break;
                };
                if launch.shader_storage_writes() || !same_draw_target(head_draw, draw) {
                    break;
                }
                if prior_reads.len() >= 256 || prior_writes.len() >= 64 {
                    break;
                }
                record_entry_uses(next, &mut prior_reads, &mut prior_writes);
                run_end = idx + 1;
            }
            Op::Copy { src, dst, .. } => {
                if next.gate.is_some()
                    || src.len == 0
                    || dst.len == 0
                    || outputs.before(next.op, next.gate).is_some()
                {
                    break;
                }
                let src_start = src.offset;
                let src_end = src.offset + src.len;
                let dst_start = dst.offset;
                let dst_end = dst.offset + dst.len;
                if spans_overlap(&prior_writes, src.buffer.handle, src_start, src_end)
                    || spans_overlap(&prior_reads, dst.buffer.handle, dst_start, dst_end)
                    || spans_overlap(&prior_writes, dst.buffer.handle, dst_start, dst_end)
                {
                    break;
                }
                hoisted.push_back(idx);
                prior_reads.push((src.buffer.handle, src_start, src_end));
                prior_writes.push((dst.buffer.handle, dst_start, dst_end));
                run_end = idx + 1;
            }
            Op::Clear(c)
                if next.gate.is_none()
                    && c.layers == 1
                    && outputs.before(next.op, next.gate).is_none() =>
            {
                run_end = idx + 1;
            }
            Op::SampleBoundary(..) | Op::SampleReport(..) | Op::Timestamp(_) => {
                if prior_writes.len() >= 64 {
                    break;
                }
                record_entry_uses(next, &mut prior_reads, &mut prior_writes);
                run_end = idx + 1;
            }
            _ => break,
        }
    }
    run_end
}

/// Scan forward across the upcoming same-target readonly draw run to collect
/// non-global barrier domains that would otherwise break `in_rp_local` mid-RP.
fn plan_rp_pre_barriers(
    entries: &[super::Entry<'_>],
    head_index: usize,
    stop: usize,
    outputs: &outputs::Pending,
    hoisted: &std::collections::VecDeque<usize>,
) -> u32 {
    let Op::Launch(head_launch) = entries[head_index].op else {
        return 0;
    };
    let Some(head_draw) = head_launch.draw() else {
        return 0;
    };
    let mut pre_bits = 0u32;
    for idx in (head_index + 1)..stop {
        let next = entries[idx];
        if next.report_cut {
            break;
        }
        match next.op {
            Op::Barrier(barrier) => {
                if barrier.global_scope() {
                    break;
                }
                if let Some(bits) = barrier.guest_bits() {
                    pre_bits |= bits;
                } else if barrier.tiled_action().is_some_and(|a| (2..=4).contains(&a)) {
                    pre_bits |= 0x06 | 0x10;
                }
            }
            Op::SampleBoundary(..) | Op::SampleReport(..) | Op::Timestamp(_) => {}
            Op::Launch(launch) => {
                if outputs.before(next.op, next.gate).is_some() {
                    break;
                }
                let Some(draw) = launch.draw() else {
                    break;
                };
                if launch.shader_storage_writes() || !same_draw_target(head_draw, draw) {
                    break;
                }
            }
            Op::Clear(c)
                if next.gate.is_none()
                    && c.layers == 1
                    && outputs.before(next.op, next.gate).is_none() => {}
            Op::ClearTexture(_)
                if next.gate.is_none() && outputs.before(next.op, next.gate).is_none() => {}
            Op::Copy { .. } if hoisted.contains(&idx) => {}
            _ => break,
        }
    }
    pre_bits
}

#[derive(Clone, Copy)]
enum PendingClear<'a> {
    Attachment(&'a crate::clear::Clear),
    Texture(&'a crate::clear::TextureClear),
}

struct FusedClearPlan<'a> {
    target_draw: usize,
    skip_clears: smallvec::SmallVec<[usize; 8]>,
    skip_pos: usize,
    clears: FusedClears<'a>,
}

/// Scan forward from an unpredicated single-layer `Op::Clear` or `Op::ClearTexture`
/// to fold consecutive matching attachment clears into the first upcoming draw's
/// `vkCmdBeginRendering(LOAD_OP_CLEAR)`.
fn plan_rp_clear_fusion<'a>(
    entries: &[super::Entry<'a>],
    head_index: usize,
    stop: usize,
    first_clear: PendingClear<'a>,
    outputs: &outputs::Pending,
) -> Option<FusedClearPlan<'a>> {
    let mut pending: smallvec::SmallVec<[(usize, PendingClear<'a>); 8]> = smallvec::SmallVec::new();
    pending.push((head_index, first_clear));
    for idx in (head_index + 1)..stop {
        let next = entries[idx];
        if next.report_cut {
            return None;
        }
        // CRITICAL: filter semantic outputs before calling `outputs.before`,
        // which panics with `unreachable!` on Timestamp/SampleReport/SampleBoundary.
        match next.op {
            Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..) => continue,
            Op::Barrier(barrier) => {
                if barrier.global_scope() {
                    return None;
                }
                continue;
            }
            Op::Clear(c) if next.gate.is_none() && c.layers == 1 => {
                if outputs.before(next.op, next.gate).is_some() || pending.len() >= 16 {
                    return None;
                }
                pending.push((idx, PendingClear::Attachment(c)));
            }
            Op::ClearTexture(c) if next.gate.is_none() => {
                if outputs.before(next.op, next.gate).is_some() || pending.len() >= 16 {
                    return None;
                }
                pending.push((idx, PendingClear::Texture(c)));
            }
            Op::Copy { .. } if next.gate.is_none() => {
                if outputs.before(next.op, next.gate).is_some() {
                    return None;
                }
            }
            Op::Launch(head_launch) => {
                let head_draw = head_launch.draw()?;
                let mut attachment = crate::draw::AttachmentClears::default();
                let mut surfaces: smallvec::SmallVec<
                    [(
                        &'a crate::Surface,
                        vk::PipelineStageFlags2,
                        vk::AccessFlags2,
                    ); 4],
                > = smallvec::SmallVec::new();
                for &(_, item) in &pending {
                    let (surface, stages, access) = match item {
                        PendingClear::Attachment(c) => {
                            if c.area != head_draw.area {
                                return None;
                            }
                            if c.aspects == vk::ImageAspectFlags::COLOR {
                                let slot = head_draw.colors.iter().position(|v| {
                                    v.as_ref().is_some_and(|v| same_attachment_view(v, &c.view))
                                })?;
                                if slot >= attachment.colors.len() {
                                    return None;
                                }
                                attachment.colors[slot] = Some(c.value);
                            } else {
                                let ds_mask =
                                    vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL;
                                if c.aspects.is_empty() || !(c.aspects & !ds_mask).is_empty() {
                                    return None;
                                }
                                if c.aspects.contains(vk::ImageAspectFlags::DEPTH) {
                                    if head_draw
                                        .depth
                                        .as_ref()
                                        .is_none_or(|v| !same_attachment_view(v, &c.view))
                                    {
                                        return None;
                                    }
                                    attachment.depth = Some(unsafe { c.value.depth_stencil.depth });
                                }
                                if c.aspects.contains(vk::ImageAspectFlags::STENCIL) {
                                    if head_draw
                                        .stencil
                                        .as_ref()
                                        .is_none_or(|v| !same_attachment_view(v, &c.view))
                                    {
                                        return None;
                                    }
                                    attachment.stencil =
                                        Some(unsafe { c.value.depth_stencil.stencil });
                                }
                            }
                            let (stages, access) = c.destination(false);
                            (c.view.surface(), stages, access)
                        }
                        PendingClear::Texture(c) => {
                            let aspects = c.region.aspects;
                            if aspects == vk::ImageAspectFlags::COLOR {
                                let slot = head_draw.colors.iter().position(|v| {
                                    v.as_ref().is_some_and(|v| {
                                        c.matches_attachment_view(v, head_draw.area)
                                    })
                                })?;
                                if slot >= attachment.colors.len() {
                                    return None;
                                }
                                attachment.colors[slot] = Some(c.value);
                            } else {
                                let ds_mask =
                                    vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL;
                                if aspects.is_empty() || !(aspects & !ds_mask).is_empty() {
                                    return None;
                                }
                                if aspects.contains(vk::ImageAspectFlags::DEPTH) {
                                    if head_draw.depth.as_ref().is_none_or(|v| {
                                        !c.matches_attachment_view(v, head_draw.area)
                                    }) {
                                        return None;
                                    }
                                    attachment.depth = Some(unsafe { c.value.depth_stencil.depth });
                                }
                                if aspects.contains(vk::ImageAspectFlags::STENCIL) {
                                    if head_draw.stencil.as_ref().is_none_or(|v| {
                                        !c.matches_attachment_view(v, head_draw.area)
                                    }) {
                                        return None;
                                    }
                                    attachment.stencil =
                                        Some(unsafe { c.value.depth_stencil.stencil });
                                }
                            }
                            let (stages, access) = c.attachment_destination();
                            (&c.surface, stages, access)
                        }
                    };
                    if let Some((_, s_stages, s_access)) = surfaces
                        .iter_mut()
                        .find(|(s, _, _)| s.0.handle == surface.0.handle)
                    {
                        *s_stages |= stages;
                        *s_access |= access;
                    } else {
                        surfaces.push((surface, stages, access));
                    }
                }
                if head_launch.image_uses().iter().any(|u| {
                    !u.attachment_only
                        && surfaces
                            .iter()
                            .any(|(s, _, _)| s.0.handle == u.surface.0.handle)
                }) {
                    return None;
                }
                let skip_clears = pending[1..].iter().map(|&(i, _)| i).collect();
                return Some(FusedClearPlan {
                    target_draw: idx,
                    skip_clears,
                    skip_pos: 0,
                    clears: FusedClears {
                        attachment,
                        surfaces,
                    },
                });
            }
            _ => return None,
        }
    }
    None
}

pub(in crate::program) fn record_owned<'a>(
    ctx: &Arc<Context>,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    mut prepared: Prepared<'a>,
    timestamps: &Batches,
    cache: Option<&Arc<tapes::Cache>>,
    tape_work: &mut [u64; tapes::WORK],
) -> Result<(commands::Commands, Recorded), Error> {
    if let Some(cache) = cache {
        prepared.retain(ctx, cache, tape_work)?;
    }
    let flags = if prepared.one_time {
        vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
    } else if prepared.native.is_empty() && !pass_timing::active() {
        vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
    } else {
        vk::CommandBufferUsageFlags::empty()
    };
    let mut chain = Chain::new(ctx, None, flags);
    let recorded = record_prepared(ctx, streams, &mut chain, timestamps, prepared)?;
    Ok((chain.finish(), recorded))
}

enum Boundary {
    Retained,
    Report(super::super::observation::PlannedReport),
}

fn record_prepared<'a>(
    ctx: &Arc<Context>,
    _streams: impl Iterator<Item = Stream<'a>> + Clone,
    chain: &mut Chain<'_>,
    timestamps: &Batches,
    prepared: Prepared<'a>,
) -> Result<Recorded, Error> {
    let Prepared {
        entries,
        native,
        report_cuts: planned,
        declined,
        refusals,
        ..
    } = prepared;
    let mut planned = planned.into_iter().peekable();
    let mut copy_work = [0; 5];
    let mut op_work = [0u64; 7];
    let mut detile_work = crate::tiling::DetileWork::default();
    let mut buffer_work = [0; 4];
    let mut published_reads = 0;
    let mut reader_releases = 0;
    let mut has_shaders = false;
    let mut scene = Vec::new();
    let mut execution_bytes = Vec::new();
    let mut at = 0;
    let mut retained = native.iter().peekable();
    let mut buffers = BufferScope::default();
    let mut host_write_stages = vk::PipelineStageFlags2::empty();
    let mut host_write_access = vk::AccessFlags2::empty();
    let host_reset = crate::timestamp::host_query_reset(ctx);
    let sample_policies = super::sample_policies(&entries);
    let mut sample_policy_work = [0u64; 3];
    for &p in &sample_policies {
        match p {
            super::SamplePolicy::Skip => sample_policy_work[0] += 1,
            super::SamplePolicy::Binary => sample_policy_work[1] += 1,
            super::SamplePolicy::Precise => sample_policy_work[2] += 1,
        }
    }
    let query_owners = std::iter::from_fn(|| {
        while at < entries.len() {
            if let Some((range, product)) = retained.next_if(|(range, _)| range.start == at) {
                if product.secondary {
                    // Secondary draw islands execute inside this primary CB without
                    // their own entry barrier, so fold their read scopes into the
                    // primary's single BufferScope::entry barrier.
                    for entry in &entries[range.clone()] {
                        buffers.join(buffers::scope(entry.op, entry.gate));
                        if let Some(use_) = entry.gate.and_then(|gate| gate.read_for(entry.op)) {
                            buffers.add(&use_.span, use_.scope);
                        }
                    }
                }
                at = range.end;
                continue;
            }
            let entry = entries[at];
            at += 1;
            has_shaders |= entry.gate.is_some() && crate::predicate::transfer::is_action(entry.op);
            match entry.op {
                Op::Launch(launch) => {
                    has_shaders = true;
                    let launch_stages = if launch.draw().is_some() {
                        crate::texture::shader_stages(&ctx.caps)
                            & !vk::PipelineStageFlags2::COMPUTE_SHADER
                    } else {
                        vk::PipelineStageFlags2::COMPUTE_SHADER
                    };
                    let mut launch_access =
                        vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::UNIFORM_READ;
                    let mut launch_write = false;
                    if launch.shader_storage_writes() {
                        launch_access |= vk::AccessFlags2::SHADER_WRITE;
                        launch_write = true;
                        host_write_stages |= crate::texture::shader_stages(&ctx.caps);
                        host_write_access |= vk::AccessFlags2::SHADER_STORAGE_WRITE;
                    }
                    buffers.join(crate::hazards::BufferScope::from_scope(
                        crate::hazards::Scope::new(launch_stages, launch_access, launch_write),
                    ));
                    if launch.draw().is_none() {
                        op_work[usize::from(launch.is_indirect_compute())] += 1;
                    }
                }
                Op::TileTransfer(_) => op_work[2] += 1,
                Op::Astc(_) => op_work[3] += 1,
                Op::Copy { origin, .. } => {
                    copy_work[origin.stat_index()] += 1;
                    op_work[4] += 1;
                }
                Op::CopyRegions(_) => {
                    copy_work[crate::commands::CopyOrigin::Helper.stat_index()] += 1;
                    op_work[4] += 1;
                }
                Op::Clear(_) | Op::ClearTexture(_) | Op::ColorMask(_) | Op::StencilMask(_) => {
                    op_work[5] += 1;
                }
                Op::Scene(op) => {
                    scene.push(op.clone());
                    op_work[6] += 1;
                }
                _ => {}
            }
            let op_scope = buffers::scope(entry.op, entry.gate);
            buffers.join(op_scope);
            if op_scope.scope.write {
                buffers::visit_execution(entry.op, entry.gate, |span, scope| {
                    if scope.write
                        && (span.buffer.raw_host.is_some() || span.buffer.memory.is_host_imported())
                    {
                        host_write_stages |= scope.stages;
                        host_write_access |= scope.access
                            & (vk::AccessFlags2::SHADER_STORAGE_WRITE
                                | vk::AccessFlags2::TRANSFER_WRITE
                                | vk::AccessFlags2::MEMORY_WRITE);
                    }
                });
            }
            if let Some(use_) = entry.gate.and_then(|gate| gate.read_for(entry.op)) {
                buffers.add(&use_.span, use_.scope);
            }
            if let Op::Launch(launch) = entry.op
                && let Some(owner) = &launch.samples
                && sample_policies.get(at - 1).copied() != Some(super::SamplePolicy::Skip)
            {
                return Some(owner);
            }
        }
        None
    });
    let mut samples = if host_reset {
        crate::samples::Recording::preallocated(query_owners)?
    } else {
        crate::samples::Recording::new(query_owners, None)?
    };
    let mut leases = Vec::with_capacity(native.len());
    let mut executed_secondaries = Vec::new();
    let mut native = native.into_iter().peekable();
    let mut outputs = outputs::Pending::default();
    let mut dependencies = dependencies::Pending::default();
    let mut seen = Hazards::scratch();
    let mut images = Images::scratch();
    let mut rendering = Rendering::ordinary(true);
    if pass_timing::active()
        && (!native.peek().is_none()
            || entries.iter().any(|e| {
                matches!(
                    e.op,
                    Op::Launch(_) | Op::TileTransfer(_) | Op::CopyImage(_) | Op::Scene(_)
                )
            }))
        && let Some(recorder) = pass_timing::PassTimingRecorder::new(ctx)?
    {
        rendering.install_pass_timing(recorder);
    }
    let batches = compare_batch::Batch::plan(&entries);
    let mut batches = batches.iter().peekable();
    let mut emitted = None;
    let mut hoisted = std::collections::VecDeque::<usize>::new();
    let mut fused_clear: Option<FusedClearPlan<'a>> = None;
    let mut report_cuts = Vec::new();
    let mut entry_index = 0;
    let mut first_segment = true;
    let mut native_work = [0; 10];
    native_work[5] = u64::from(native.peek().is_none());
    let mut generated_work = declined;
    // External visibility needs only the admitted consumer domains. Exact
    // ranges still govern every internal hazard and original report cut.
    let enc_opts = current_encoding_options();
    let skip_entry = enc_opts.entry_mode == EntryBarrierMode::SkipReadonly && !buffers.scope.write;
    if enc_opts.entry_mode == EntryBarrierMode::PublishReadonly {
        buffers.join(BufferScope::readonly_all(&ctx.caps));
    }
    let entry_barrier = if skip_entry {
        None
    } else {
        buffers.entry(&ctx.caps)
    };
    if entry_barrier.is_some() || skip_entry {
        dependencies.mark_external_ordered();
    }
    buffer_work[0] = u64::from(entry_barrier.is_some());
    let mut deferred_outputs = None;
    loop {
        let boundary = chain.segment(|cmd| {
            rendering.reset_command_buffer();
            if first_segment {
                if let Some(barrier) = &entry_barrier {
                    unsafe {
                        ctx.vk.cmd_pipeline_barrier2(
                            cmd,
                            &vk::DependencyInfo::default()
                                .memory_barriers(std::slice::from_ref(barrier)),
                        );
                    }
                }
                timestamps.begin(cmd);
                samples.reset(cmd);
                rendering.reset_pass_timing(ctx, cmd);
                first_segment = false;
            }
            while entry_index < entries.len() {
                let entry = entries[entry_index];
                let op = entry.op;
                let timestamps = timestamps.for_source(entry.source);
                if let Some((range, product_ref)) =
                    native.peek().filter(|(r, _)| r.start == entry_index)
                {
                    let is_secondary = product_ref.secondary;
                    let range = range.clone();
                    samples.end_draw(cmd);
                    let draws = &entries[range.clone()];
                    if let Some(cause) = draws
                        .iter()
                        .find_map(|entry| outputs.before(entry.op, entry.gate))
                    {
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            cause,
                            None,
                        )?;
                    }
                    dependencies.before(op, ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::IslandEntry));
                    if is_secondary {
                        // Emit exact in-CB buffer hazards before executing the
                        // reusable secondary CB inline (zero primary CB split).
                        let mut deps = smallvec::SmallVec::new();
                        for entry in draws {
                            let Op::Launch(launch) = entry.op else {
                                unreachable!()
                            };
                            launch.visit_buffer_uses(|use_| {
                                seen.read_only_span(use_.span, use_.scope, &mut deps);
                            });
                            if let Some(gate) = entry.gate {
                                seen.read_only_span(
                                    &gate.read().span,
                                    crate::hazards::Scope::new(
                                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                                        vk::AccessFlags2::SHADER_STORAGE_READ,
                                        false,
                                    ),
                                    &mut deps,
                                );
                            }
                        }
                        super::super::encode::synchronize_buffers(
                            ctx,
                            cmd,
                            &deps,
                            &mut buffer_work,
                        );
                        for entry in draws {
                            let Op::Launch(launch) = entry.op else {
                                unreachable!()
                            };
                            images.launch(
                                cmd,
                                launch
                                    .image_uses()
                                    .iter()
                                    .filter(|use_| !use_.attachment_only),
                                false,
                            );
                        }
                        let (_, product) = native.next().unwrap();
                        let island_timing = rendering.begin_op_timing(ctx, cmd);
                        unsafe { ctx.vk.cmd_execute_commands(cmd, &[product.command]) };
                        if let Some(start_q) = island_timing {
                            let label = draws
                                .first()
                                .and_then(|e| match e.op {
                                    Op::Launch(l) => l.draw().map(|d| {
                                        let mut s = pass_timing::format_draw_target(d);
                                        s.push(':');
                                        pass_timing::append_hex8(&mut s, l.graphics_fingerprint());
                                        s
                                    }),
                                    _ => None,
                                })
                                .unwrap_or_else(|| "island".to_owned());
                            rendering.end_op_timing(
                                ctx,
                                cmd,
                                start_q,
                                "rp_island",
                                label,
                                draws.len() as u32,
                            );
                        }
                        executed_secondaries.push(product.command);
                        let recorded = product.recorded;
                        samples.adopt(&recorded.samples)?;
                        for surface in &recorded.writes {
                            images.initialize(surface);
                        }
                        for surface in &recorded.seed_images {
                            images.seed(surface);
                        }
                        has_shaders |= recorded.has_shaders;
                        for (sum, value) in native_work.iter_mut().zip(recorded.native_work) {
                            *sum += value;
                        }
                        for (sum, value) in generated_work.iter_mut().zip(recorded.generated_work) {
                            *sum += value;
                        }
                        for (sum, value) in rendering.work.iter_mut().zip(recorded.rendering_work) {
                            *sum += value;
                        }
                        for (sum, value) in rendering.cuts.iter_mut().zip(recorded.rendering_cuts) {
                            *sum += value;
                        }
                        for (sum, value) in buffer_work.iter_mut().zip(recorded.buffer_work) {
                            *sum += value;
                        }
                        published_reads += recorded.published_reads;
                        rendering.finished_region();
                        leases.push(product.lease);
                        dependencies.record(op);
                        entry_index = range.end;
                        continue;
                    }
                    // The tape's retained entry barrier publishes these exact
                    // read stages. Keep their original ranges for subsequent
                    // write-after-read hazards, without rebuilding barriers.
                    for entry in draws {
                        let Op::Launch(launch) = entry.op else {
                            unreachable!()
                        };
                        launch.visit_buffer_uses(|use_| {
                            seen.acquired_read(use_.span, use_.scope);
                        });
                        if let Some(gate) = entry.gate {
                            seen.acquired_read(
                                &gate.read().span,
                                crate::hazards::Scope::new(
                                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                                    vk::AccessFlags2::SHADER_STORAGE_READ,
                                    false,
                                ),
                            );
                        }
                        // Changing shader images can follow an opaque writer
                        // in this outer stream. Fixed attachment effects and
                        // all internal transitions belong to the tape body.
                        images.launch(
                            cmd,
                            launch
                                .image_uses()
                                .iter()
                                .filter(|use_| !use_.attachment_only),
                            false,
                        );
                    }
                    dependencies.record(op);
                    entry_index = range.end;
                    return Ok(Some(Boundary::Retained));
                }
                if let Some(batch) = batches.next_if(|batch| batch.head == entry_index) {
                    samples.end_draw(cmd);
                    dependencies.before(op, ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::Compare));
                    outputs.reports.push(batch.record(
                        ctx,
                        cmd,
                        &entries,
                        &mut seen,
                        &mut buffer_work,
                    )?);
                    rendering.invalidate_heap();
                    rendering.compare_preamble(batch.rows.len() as u64);
                    emitted = Some(batch.rows.iter().copied().peekable());
                }
                let moved = emitted
                    .as_mut()
                    .is_some_and(|rows| rows.next_if_eq(&entry_index).is_some());
                let cur_index = entry_index;
                entry_index += 1;
                if moved {
                    dependencies.record(op);
                    continue;
                }
                if hoisted.front() == Some(&cur_index) {
                    hoisted.pop_front();
                    continue;
                }
                if let Some(plan) = &mut fused_clear
                    && plan.skip_clears.get(plan.skip_pos) == Some(&cur_index)
                {
                    plan.skip_pos += 1;
                    continue;
                }
                let mut ops = entries[entry_index..]
                    .iter()
                    .take_while(|next| next.source == entry.source && !next.report_cut)
                    .map(|next| next.op)
                    .peekable();
                let semantic = matches!(
                    op,
                    Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..)
                );
                if let Op::Barrier(barrier) = op {
                    if barrier.global_scope() {
                        samples.end_draw(cmd);
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            outputs::Cause::Barrier,
                            None,
                        )?;
                    } else if barrier.tiled_action().is_some_and(|a| (2..=4).contains(&a)) {
                        samples.end_draw(cmd);
                    }
                    dependencies.queue(*barrier, ctx, cmd, &mut seen, &mut rendering);
                } else if semantic {
                    samples.end_draw(cmd);
                    outputs.queue(cmd, op, timestamps, &mut samples, None)?;
                } else {
                    if let Some(cause) = outputs.before(op, entry.gate) {
                        samples.end_draw(cmd);
                        let compare = (matches!(cause, outputs::Cause::Compare)
                            && !entry.report_cut
                            && !dependencies.has_order())
                        .then_some(op);
                        if outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            cause,
                            compare,
                        )? {
                            dependencies.record(op);
                            continue;
                        }
                    }
                    if dependencies.will_emit(op) {
                        samples.end_draw(cmd);
                    }
                    dependencies.before(op, ctx, cmd, &mut rendering);
                    if !entry.report_cut
                        && let Some(run) = tiling::select(op, &mut ops, &outputs)
                    {
                        samples.end_draw(cmd);
                        rendering.end(ctx, cmd, Cut::Command(Command::ImageTransfer));
                        entry_index += run.len() - 1;
                        let run_timing = rendering.begin_op_timing(ctx, cmd);
                        let run_label = run_timing.map(|_| {
                            let bytes: u64 = run.transfers().map(|(t, _)| t.dense_bytes()).sum();
                            format!("to_img:{bytes}B:tile({}x)", run.len())
                        });
                        tiling::record(run, cmd, &mut seen, &mut images, &mut detile_work);
                        if let (Some(start_q), Some(label)) = (run_timing, run_label) {
                            rendering.end_op_timing(ctx, cmd, start_q, "tile", label, 0);
                        }
                        rendering.invalidate_heap();
                        dependencies.record(op);
                        continue;
                    }
                    if matches!(op, Op::SampleReduce(_)) {
                        samples.end_draw(cmd);
                        outputs.queue(cmd, op, None, &mut samples, None)?;
                        // Issued slots must be copied before a following native
                        // command resets them, even without a counter reader.
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            outputs::Cause::AliasOrOpaque,
                            None,
                        )?;
                    } else {
                        let first_fusable_clear =
                            if !entry.report_cut && entry.gate.is_none() && fused_clear.is_none() {
                                match op {
                                    Op::Clear(c)
                                        if c.layers == 1
                                            && (!rendering.active()
                                                || rendering.inline_clear(c).is_none()) =>
                                    {
                                        Some(PendingClear::Attachment(c))
                                    }
                                    Op::ClearTexture(c)
                                        if !rendering.active()
                                            || rendering.inline_clear_texture(c).is_none() =>
                                    {
                                        Some(PendingClear::Texture(c))
                                    }
                                    _ => None,
                                }
                            } else {
                                None
                            };
                        if let Some(first_clear) = first_fusable_clear {
                            let mut stop = entries.len().min(cur_index + 64);
                            if let Some((r, _)) = native.peek() {
                                stop = stop.min(r.start);
                            }
                            if let Some(b) = batches.peek() {
                                stop = stop.min(b.head);
                            }
                            if let Some(plan) = plan_rp_clear_fusion(
                                &entries,
                                cur_index,
                                stop,
                                first_clear,
                                &outputs,
                            ) {
                                if rendering.active() {
                                    samples.end_draw(cmd);
                                    rendering.end(ctx, cmd, Cut::Target);
                                }
                                fused_clear = Some(plan);
                                continue;
                            }
                        }
                        if !rendering.active()
                            && !entry.report_cut
                            && hoisted.is_empty()
                            && let Op::Launch(head_launch) = op
                            && head_launch.draw().is_some()
                            && !head_launch.shader_storage_writes()
                        {
                            let mut stop = entries.len().min(cur_index + 256);
                            if let Some((r, _)) = native.peek() {
                                stop = stop.min(r.start);
                            }
                            if let Some(b) = batches.peek() {
                                stop = stop.min(b.head);
                            }
                            let run_end = plan_rp_copy_hoists(
                                &entries,
                                cur_index,
                                stop,
                                &outputs,
                                &mut hoisted,
                                seen.has_writers(),
                            );
                            if !hoisted.is_empty() {
                                for &copy_idx in &hoisted {
                                    let copy_entry = entries[copy_idx];
                                    record_op(
                                        ctx,
                                        cmd,
                                        copy_entry.op,
                                        &mut seen,
                                        &mut images,
                                        &mut rendering,
                                        &mut published_reads,
                                        &mut buffer_work,
                                        &mut samples,
                                        super::SamplePolicy::Skip,
                                        host_reset,
                                        None,
                                        None,
                                        None,
                                        &mut execution_bytes,
                                        || {},
                                    )?;
                                    dependencies.record_published_transfer();
                                }
                                // Make all hoisted copy destinations visible to the upcoming
                                // render pass in ONE coalesced barrier before vkCmdBeginRendering,
                                // preventing mid-pass Cut::BufferDependency splits.
                                let read_scope = crate::hazards::Scope::new(
                                    crate::texture::shader_stages(&ctx.caps)
                                        | vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT
                                        | vk::PipelineStageFlags2::INDEX_INPUT
                                        | vk::PipelineStageFlags2::DRAW_INDIRECT,
                                    vk::AccessFlags2::SHADER_READ
                                        | vk::AccessFlags2::UNIFORM_READ
                                        | vk::AccessFlags2::VERTEX_ATTRIBUTE_READ
                                        | vk::AccessFlags2::INDEX_READ
                                        | vk::AccessFlags2::INDIRECT_COMMAND_READ,
                                    false,
                                );
                                let mut deps = smallvec::SmallVec::new();
                                for &copy_idx in &hoisted {
                                    if let Op::Copy { dst, .. } = entries[copy_idx].op {
                                        seen.read_only_span(dst, read_scope, &mut deps);
                                    }
                                }
                                super::super::encode::synchronize_buffers(
                                    ctx,
                                    cmd,
                                    &deps,
                                    &mut buffer_work,
                                );
                            }
                            // Pre-acquire pending `seen` buffer writes for upcoming same-target
                            // readonly draws in ONE coalesced barrier before vkCmdBeginRendering,
                            // preventing lazy per-draw mid-RP Cut::BufferDependency splits.
                            if run_end > cur_index + 1 && seen.has_writers() {
                                let mut pre_deps = smallvec::SmallVec::new();
                                for idx in (cur_index + 1)..run_end {
                                    let next = entries[idx];
                                    if let Op::Launch(launch) = next.op
                                        && launch.draw().is_some()
                                        && !launch.shader_storage_writes()
                                    {
                                        buffers::visit_execution(
                                            next.op,
                                            next.gate,
                                            |span, scope| {
                                                if !scope.write {
                                                    seen.read_only_span(span, scope, &mut pre_deps);
                                                }
                                            },
                                        );
                                        if let Some(use_) =
                                            next.gate.and_then(|g| g.read_for(next.op))
                                        {
                                            seen.read_only_span(
                                                &use_.span,
                                                use_.scope,
                                                &mut pre_deps,
                                            );
                                        }
                                    }
                                }
                                if !pre_deps.is_empty() {
                                    super::super::encode::synchronize_buffers(
                                        ctx,
                                        cmd,
                                        &pre_deps,
                                        &mut buffer_work,
                                    );
                                }
                            }
                            // Pre-flush non-framebuffer dependency domains once before
                            // vkCmdBeginRendering when an upcoming non-global barrier in this
                            // same-target readonly run would otherwise force an out-of-RP cut.
                            if dependencies.pre_rp_flush_needed(u32::MAX) != 0 {
                                let pre_bits = plan_rp_pre_barriers(
                                    &entries, cur_index, stop, &outputs, &hoisted,
                                );
                                let flush_bits = dependencies.pre_rp_flush_needed(pre_bits);
                                if flush_bits != 0 {
                                    dependencies.pre_rp_flush(flush_bits, ctx, cmd, &mut rendering);
                                }
                            }
                        }
                        let load_clears = if fused_clear
                            .as_ref()
                            .is_some_and(|plan| plan.target_draw == cur_index)
                        {
                            fused_clear.take()
                        } else {
                            None
                        };
                        let mut open_stores = if !rendering.active()
                            && matches!(op, Op::Launch(l) if l.draw().is_some())
                        {
                            let mut stop = entries.len().min(cur_index + 256);
                            if let Some((r, _)) = native.peek() {
                                stop = stop.min(r.start);
                            }
                            if let Some(b) = batches.peek() {
                                stop = stop.min(b.head);
                            }
                            plan_rp_open_stores(&entries, cur_index, stop)
                        } else {
                            None
                        };
                        if let (Some(stores), Some(plan)) = (&mut open_stores, &load_clears) {
                            plan.clears.attachment.apply_to_stores(stores);
                        }
                        let policy = sample_policies
                            .get(cur_index)
                            .copied()
                            .unwrap_or(super::SamplePolicy::Skip);
                        record_op(
                            ctx,
                            cmd,
                            op,
                            &mut seen,
                            &mut images,
                            &mut rendering,
                            &mut published_reads,
                            &mut buffer_work,
                            &mut samples,
                            policy,
                            host_reset,
                            entry.gate,
                            open_stores,
                            load_clears.as_ref().map(|plan| &plan.clears),
                            &mut execution_bytes,
                            || {},
                        )?;
                    }
                    dependencies.record(op);
                }
                if entry.report_cut {
                    samples.end_draw(cmd);
                    let cut = planned.next_if(|cut| cut.entry == entry_index - 1).ok_or(
                        Error::Invalid("recorded observation lost its whole publication interval"),
                    )?;
                    // The host point publishes only these demanded spans.
                    // Disjoint reports keep their original samples, owners
                    // and hazards for the next consumer or final tail.
                    if cut.observes(&outputs) {
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            outputs::Cause::Observation,
                            None,
                        )?;
                    }
                    dependencies.finish(ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::Observation));
                    return Ok(Some(Boundary::Report(cut)));
                }
            }
            samples.end_draw(cmd);
            if enc_opts.defer_tail_outputs && outputs.has_pending() && samples.has_no_pending() {
                deferred_outputs = outputs.take_deferred();
            } else {
                outputs.flush(
                    ctx,
                    cmd,
                    &mut seen,
                    &mut rendering,
                    &mut buffer_work,
                    outputs::Cause::Finish,
                    None,
                )?;
            }
            rendering.end(ctx, cmd, Cut::Finish);
            dependencies.finish_tail(ctx, cmd, &mut rendering);
            let releases = images.tail_releases();
            // Emit host visibility release ONLY when this stream actually wrote
            // host-mappable buffers, using exact producer stages (never ALL_COMMANDS).
            let raw_release = !host_write_stages.is_empty() && take_tail_host_raw_release();
            if !releases.is_empty() || raw_release {
                let memory = vk::MemoryBarrier2::default()
                    .src_stage_mask(host_write_stages)
                    .src_access_mask(host_write_access)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ);
                let memory_barriers = if raw_release {
                    std::slice::from_ref(&memory)
                } else {
                    &[]
                };
                unsafe {
                    ctx.vk.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default()
                            .memory_barriers(memory_barriers)
                            .image_memory_barriers(&releases),
                    );
                }
            }
            reader_releases += releases.len() as u64;
            Ok(None)
        })?;
        match boundary {
            None => break,
            Some(Boundary::Report(cut)) => {
                report_cuts.push(cut.recorded(chain.command_count()));
                continue;
            }
            Some(Boundary::Retained) => {}
        }
        let (_, product) = native.next().unwrap();
        chain.retained(&product);
        let recorded = product.recorded;
        samples.adopt(&recorded.samples)?;
        for surface in &recorded.writes {
            images.initialize(surface);
        }
        for surface in &recorded.seed_images {
            images.seed(surface);
        }
        has_shaders |= recorded.has_shaders;
        for (sum, value) in native_work.iter_mut().zip(recorded.native_work) {
            *sum += value;
        }
        for (sum, value) in generated_work.iter_mut().zip(recorded.generated_work) {
            *sum += value;
        }
        for (sum, value) in rendering.work.iter_mut().zip(recorded.rendering_work) {
            *sum += value;
        }
        for (sum, value) in rendering.cuts.iter_mut().zip(recorded.rendering_cuts) {
            *sum += value;
        }
        for (sum, value) in buffer_work.iter_mut().zip(recorded.buffer_work) {
            *sum += value;
        }
        published_reads += recorded.published_reads;
        reader_releases += recorded.reader_releases;
        rendering.finished_region();
        leases.push(product.lease);
    }
    for cmd in executed_secondaries {
        chain.track_secondary(cmd);
    }
    let (writes, seed_images) = images.finish_vecs();
    let samples = Arc::new(samples.finish()?);
    let pass_timing = rendering.finish_pass_timing();
    Ok(Recorded {
        samples,
        pass_timing,
        execution_bytes,
        tapes: leases,
        generated_work,
        generated_refusals: refusals,
        native_work,
        rendering_work: rendering.work,
        rendering_cuts: rendering.cuts,
        draw_commands_removed: rendering.draw_commands_removed,
        query_work: outputs.work,
        report_work: outputs.report_work,
        reports: outputs.reports,
        deferred_outputs,
        report_cuts,
        dependency_work: dependencies.work,
        sample_policy_work,
        op_work,
        copy_work,
        detile_work,
        depth_route_ids: Box::default(),
        buffer_work,
        writes,
        seed_images,
        has_shaders,
        scene,
        published_reads,
        reader_releases,
    })
}
