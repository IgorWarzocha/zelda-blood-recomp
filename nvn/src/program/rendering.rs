//! Attachment order belongs to one rendering instance. End it only when a
//! changed target or a real dependency requires a command outside rendering.
use super::{images::Images, pass_timing::PassTimingRecorder};
use crate::{
    TextureView,
    commands::Op,
    context::Context,
    execute::{DrawScope, Launch},
};
use ash::vk;
use std::sync::Arc;

pub(crate) const WORK: usize = 10;

#[derive(Clone, Copy)]
pub(super) enum Cut {
    Target,
    ImageDependency,
    BufferDependency,
    QueryOutput,
    Command(Command),
    Finish,
    StorePolicy,
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Compare,
    GateCopy,
    Dispatch,
    BufferTransfer,
    ImageTransfer,
    Barrier,
    IslandEntry,
    IslandBody,
    Observation,
    Other,
}

impl Command {
    pub fn for_op(op: &Op) -> Self {
        match op {
            Op::Compare(_) => Self::Compare,
            Op::Launch(_) => Self::Dispatch,
            Op::Copy { .. } | Op::CopyRegions(_) | Op::Fill { .. } => Self::BufferTransfer,
            Op::TileTransfer(_)
            | Op::Image(_)
            | Op::CopyImage(_)
            | Op::Regions(_)
            | Op::ReadBlocks(_)
            | Op::Astc(_) => Self::ImageTransfer,
            Op::EventSignal(_) | Op::HostRaw(_) | Op::HostRead(_) | Op::Scene(_) => {
                Self::Observation
            }
            _ => Self::Other,
        }
    }
}

pub(super) const PREAMBLE: usize = 7 + Command::Other as usize + 1;
pub(super) const CUT_WORK: usize = PREAMBLE + 2;
pub(super) type Cuts = [u64; CUT_WORK];

#[derive(Default)]
pub(super) struct Rendering<'a> {
    current: Option<&'a Launch>,
    open_stores: crate::output::AttachmentStores,
    rate_draw: Option<&'a Launch>,
    heap: Option<usize>,
    state: crate::draw::DynamicStateCache<'a>,
    rate_reopens: bool,
    pass_timing: Option<Box<PassTimingRecorder>>,
    // Instances, continued draws, scoped acquires, removed attachment acquires,
    // rate conversions/reuse, color/depth/stencil NONE stores, reused reopens.
    pub(crate) work: [u64; WORK],
    pub(crate) cuts: Cuts,
    pub(crate) draw_commands_removed: [u64; 6],
}

fn view(a: &Option<TextureView>, b: &Option<TextureView>) -> bool {
    a.as_ref().map(|v| v.0.handle) == b.as_ref().map(|v| v.0.handle)
}

/// True when two views address the exact same attachment subresource, format,
/// and swizzle (even if created with different usage/aspect handle flags).
pub(super) fn same_attachment_view(a: &TextureView, b: &TextureView) -> bool {
    if a.0.handle == b.0.handle {
        return true;
    }
    let ai = a.info();
    let bi = b.info();
    a.surface().0.handle == b.surface().0.handle
        && ai.format == bi.format
        && ai.levels == bi.levels
        && ai.layers == bi.layers
        && ai.swizzle == bi.swizzle
}

impl<'a> Rendering<'a> {
    pub(super) fn ordinary(rate_reopens: bool) -> Self {
        Self {
            rate_reopens,
            ..Self::default()
        }
    }

    pub(super) fn active(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn install_pass_timing(&mut self, recorder: PassTimingRecorder) {
        self.pass_timing = Some(Box::new(recorder));
    }

    pub(super) fn reset_pass_timing(&self, ctx: &Context, cmd: vk::CommandBuffer) {
        if let Some(pt) = self.pass_timing.as_deref() {
            pt.reset(ctx, cmd);
        }
    }

    pub(super) fn begin_rp_timing(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        draw: &crate::draw::Draw,
    ) {
        if let Some(pt) = self.pass_timing.as_deref_mut() {
            pt.begin_rp(ctx, cmd, draw);
        }
    }

    pub(super) fn begin_op_timing(&mut self, ctx: &Context, cmd: vk::CommandBuffer) -> Option<u32> {
        self.pass_timing.as_deref_mut()?.begin_op(ctx, cmd)
    }

    pub(super) fn end_op_timing(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        start_q: u32,
        kind: &'static str,
        label: String,
        draws: u32,
    ) {
        if let Some(pt) = self.pass_timing.as_deref_mut() {
            pt.end_op(ctx, cmd, start_q, kind, label, draws);
        }
    }

    pub(super) fn finish_pass_timing(&mut self) -> Option<Arc<super::pass_timing::PassTimings>> {
        self.pass_timing.take().and_then(|pt| pt.finish())
    }

    pub(super) fn compare_preamble(&mut self, count: u64) {
        self.cuts[PREAMBLE] += count;
        self.cuts[PREAMBLE + 1] += 1;
    }

    pub(super) fn continuation(&self, launch: &Launch, images: &Images) -> Result<(), Cut> {
        let (Some(prior), Some(next)) = (self.current, launch.draw()) else {
            return Err(Cut::Target);
        };
        let prior = prior.draw().unwrap();
        let same_rate = match (&prior.rate, &next.rate) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_plan(b),
            _ => false,
        };
        if !same_rate
            || prior.area != next.area
            || !prior.colors.same_slots_by(&next.colors, view)
            || !view(&prior.depth, &next.depth)
            || !view(&prior.stencil, &next.stencil)
        {
            return Err(Cut::Target);
        }
        // Any attachment opened with STORE_OP_NONE must remain read-only for
        // the whole rendering instance. Lookahead intersects upcoming draws so
        // mixed passes open with STORE and avoid StorePolicy cuts.
        if !self.open_stores.allows(launch.attachment_stores()) {
            return Err(Cut::StorePolicy);
        }
        // Descriptor writes and attachment feedback keep their outside-rendering
        // acquire. The rate source is a shader reader too. These proofs preserve
        // its converted pixels only while this rendering instance stays open.
        if launch
            .image_uses()
            .iter()
            .all(|use_| use_.attachment_only || !use_.writes() && images.reader_ready(use_))
        {
            Ok(())
        } else {
            Err(Cut::ImageDependency)
        }
    }

    /// Return a `vk::ClearAttachment` if `clear` targets an attachment of the
    /// currently open dynamic rendering instance within its render area.
    pub(super) fn inline_clear(&self, clear: &crate::clear::Clear) -> Option<vk::ClearAttachment> {
        let draw = self.current?.draw()?;
        if clear.layers != 1 {
            return None;
        }
        let ca = clear.area;
        let da = draw.area;
        if ca.offset.x < da.offset.x
            || ca.offset.y < da.offset.y
            || ca.offset.x.checked_add(ca.extent.width as i32)?
                > da.offset.x.checked_add(da.extent.width as i32)?
            || ca.offset.y.checked_add(ca.extent.height as i32)?
                > da.offset.y.checked_add(da.extent.height as i32)?
        {
            return None;
        }
        if clear.aspects == vk::ImageAspectFlags::COLOR {
            let slot = draw.colors.iter().position(|v| {
                v.as_ref()
                    .is_some_and(|v| same_attachment_view(v, &clear.view))
            })?;
            if self
                .open_stores
                .op(crate::output::AttachmentSlot::Color(slot))
                != vk::AttachmentStoreOp::STORE
            {
                return None;
            }
            return Some(
                vk::ClearAttachment::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .color_attachment(slot as u32)
                    .clear_value(clear.value),
            );
        }
        let need_depth = clear.aspects.contains(vk::ImageAspectFlags::DEPTH);
        let need_stencil = clear.aspects.contains(vk::ImageAspectFlags::STENCIL);
        if !need_depth && !need_stencil {
            return None;
        }
        if need_depth
            && (draw
                .depth
                .as_ref()
                .is_none_or(|v| !same_attachment_view(v, &clear.view))
                || self.open_stores.op(crate::output::AttachmentSlot::Depth)
                    != vk::AttachmentStoreOp::STORE)
        {
            return None;
        }
        if need_stencil
            && (draw
                .stencil
                .as_ref()
                .is_none_or(|v| !same_attachment_view(v, &clear.view))
                || self.open_stores.op(crate::output::AttachmentSlot::Stencil)
                    != vk::AttachmentStoreOp::STORE)
        {
            return None;
        }
        Some(
            vk::ClearAttachment::default()
                .aspect_mask(clear.aspects)
                .color_attachment(0)
                .clear_value(clear.value),
        )
    }

    /// Return a `vk::ClearAttachment` if `clear` (`Op::ClearTexture`) targets a
    /// full single-layer attachment of the currently open dynamic rendering instance.
    pub(super) fn inline_clear_texture(
        &self,
        clear: &crate::clear::TextureClear,
    ) -> Option<vk::ClearAttachment> {
        let draw = self.current?.draw()?;
        let aspects = clear.region.aspects;
        if aspects == vk::ImageAspectFlags::COLOR {
            let slot = draw.colors.iter().position(|v| {
                v.as_ref()
                    .is_some_and(|v| clear.matches_attachment_view(v, draw.area))
            })?;
            if self
                .open_stores
                .op(crate::output::AttachmentSlot::Color(slot))
                != vk::AttachmentStoreOp::STORE
            {
                return None;
            }
            return Some(
                vk::ClearAttachment::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .color_attachment(slot as u32)
                    .clear_value(clear.value),
            );
        }
        let need_depth = aspects.contains(vk::ImageAspectFlags::DEPTH);
        let need_stencil = aspects.contains(vk::ImageAspectFlags::STENCIL);
        if !need_depth && !need_stencil {
            return None;
        }
        if need_depth
            && (draw
                .depth
                .as_ref()
                .is_none_or(|v| !clear.matches_attachment_view(v, draw.area))
                || self.open_stores.op(crate::output::AttachmentSlot::Depth)
                    != vk::AttachmentStoreOp::STORE)
        {
            return None;
        }
        if need_stencil
            && (draw
                .stencil
                .as_ref()
                .is_none_or(|v| !clear.matches_attachment_view(v, draw.area))
                || self.open_stores.op(crate::output::AttachmentSlot::Stencil)
                    != vk::AttachmentStoreOp::STORE)
        {
            return None;
        }
        Some(
            vk::ClearAttachment::default()
                .aspect_mask(aspects)
                .color_attachment(0)
                .clear_value(clear.value),
        )
    }

    pub(super) fn same_heap(&self, heap: Option<usize>) -> bool {
        heap.is_some() && self.heap == heap
    }

    pub(super) fn state_cache_mut(&mut self) -> &mut crate::draw::DynamicStateCache<'a> {
        &mut self.state
    }

    /// The conversion precedes the guest gate and owns a private image. A
    /// buffer-only query or compare cut may end rendering without revoking it.
    pub(super) fn reopen_rate(&self, next: &Launch, images: &Images) -> Option<vk::Image> {
        let prior = self.rate_draw?.draw()?;
        let next = next.draw()?;
        let (prior_rate, rate) = prior.rate.as_ref().zip(next.rate.as_ref())?;
        let source = rate.source().surface().0.handle;
        (prior.area == next.area && prior_rate.same_plan(rate) && !images.written(source))
            .then_some(source)
    }

    pub(super) fn invalidate_heap(&mut self) {
        self.heap = None;
    }

    pub(super) fn invalidate_draw_state(&mut self) {
        self.state.reset();
        self.heap = None;
    }

    pub(super) fn reset_command_buffer(&mut self) {
        self.current = None;
        self.rate_draw = None;
        self.invalidate_draw_state();
    }

    pub(super) fn accept(
        &mut self,
        launch: &'a Launch,
        scope: DrawScope,
        heap: Option<usize>,
        stores: crate::output::AttachmentStores,
    ) {
        let continued = scope.continued();
        let reopened = scope == DrawScope::ReopenRate;
        let draw = launch.draw().unwrap();
        self.heap = heap;
        self.current = Some(launch);
        if !continued {
            self.open_stores = stores;
        }
        if self.rate_reopens {
            self.rate_draw = draw.rate.is_some().then_some(launch);
        }
        self.work[usize::from(continued)] += 1;
        if draw.rate.is_some() {
            self.work[4 + usize::from(continued || reopened)] += 1;
            self.work[9] += u64::from(reopened);
        }
        if !continued {
            for (sum, count) in self.work[6..9].iter_mut().zip(stores.none_counts()) {
                *sum += count;
            }
        }
        if let Some(pt) = self.pass_timing.as_deref_mut() {
            pt.record_rp_draw(launch);
        }
    }

    /// The separate retained primary or executed secondary CB invalidates
    /// primary CB graphics state. Keep accounting, reset all cached state.
    pub(super) fn finished_region(&mut self) {
        self.reset_command_buffer();
        self.count_cut(Cut::Command(Command::IslandBody));
    }

    fn count_cut(&mut self, cut: Cut) {
        let index = match cut {
            Cut::Target => 0,
            Cut::ImageDependency => 1,
            Cut::BufferDependency => 2,
            Cut::QueryOutput => 3,
            Cut::Command(reason) => {
                self.cuts[7 + reason as usize] += 1;
                4
            }
            Cut::Finish => 5,
            Cut::StorePolicy => 6,
        };
        self.cuts[index] += 1;
    }

    pub(super) fn end(&mut self, ctx: &Context, cmd: vk::CommandBuffer, cut: Cut) {
        // Vulkan and RADV preserve graphics pipeline, dynamic state, vertex
        // input, and vertex/index buffer bindings across vkCmdEndRendering.
        // Drop only the descriptor heap witness on compute/helper cuts; callers
        // that bind internal graphics pipelines call invalidate_draw_state().
        if matches!(
            cut,
            Cut::QueryOutput
                | Cut::Command(Command::Compare | Command::GateCopy | Command::Dispatch)
        ) {
            self.invalidate_heap();
        }
        if !matches!(cut, Cut::QueryOutput | Cut::Command(Command::Compare)) {
            self.rate_draw = None;
        }
        if self.current.take().is_some() {
            self.count_cut(cut);
            unsafe { ctx.vk.cmd_end_rendering(cmd) };
            if let Some(pt) = self.pass_timing.as_deref_mut() {
                pt.end_rp(ctx, cmd);
            }
        }
    }
}
