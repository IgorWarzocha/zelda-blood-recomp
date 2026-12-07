use crate::{
    Draw, Error, PhysicalSlice, Pipeline, Recorder, ShaderPacket, TextureEffects, commands::Op,
    descriptor::Bound, image_footprint::ImageFootprint,
};
use ash::vk;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
mod buffers;
mod diagnostic;
pub(crate) use diagnostic::{ExecutionProbe, ExecutionStatistics};
mod encode;
mod images;
pub(crate) mod plan;
pub(crate) use images::{ImageRole, ImageUse};
pub use plan::LaunchPlan;

#[derive(Clone)]
enum Action {
    Dispatch([u32; 3]),
    Indirect(PhysicalSlice),
    Draw(Draw),
}

#[derive(Clone, Copy, Default)]
pub(crate) struct GuestSummary {
    pub(crate) min_addr: u64,
    pub(crate) max_addr: u64,
    pub(crate) buckets: [u64; 4],
    pub(crate) has_envelope: bool,
    pub(crate) known_complete: bool,
    pub(crate) writes: bool,
    pub(crate) any_access: bool,
    pub(crate) has_non_guest: bool,
}

fn fold_guest_operands(summary: &mut GuestSummary, operands: &[crate::hazards::Use]) {
    for operand in operands {
        if let Some(origin) = operand.span.buffer.guest_origin.get() {
            let start = operand.span.buffer.address + operand.span.offset;
            if origin.contains(start, operand.span.len) {
                summary.any_access = true;
                if operand.scope.write {
                    summary.writes = true;
                }
                if operand.span.len != 0 {
                    let end = start + operand.span.len;
                    summary.min_addr = summary.min_addr.min(start);
                    summary.max_addr = summary.max_addr.max(end);
                    summary.buckets = crate::physical::inputs::buckets_or(
                        summary.buckets,
                        crate::physical::inputs::range_buckets(start, end),
                    );
                    summary.has_envelope = true;
                }
            } else if operand.span.len != 0 {
                summary.has_non_guest = true;
            }
        } else if operand.span.len != 0 {
            summary.has_non_guest = true;
        }
    }
}

pub(crate) struct Launch {
    pub samples: Option<crate::Samples>,
    pipeline: Pipeline,
    packet: ShaderPacket,
    action: Action,
    buffer_stages: vk::PipelineStageFlags2,
    buffer_writes: bool,
    buffer_scope: crate::hazards::BufferScope,
    buffer_operands: smallvec::SmallVec<[crate::hazards::Use; 4]>,
    guest_summary: GuestSummary,
    clean_accepted_gen: AtomicU64,
    resources: plan::Invocation,
    /// Present only when `packet.storage_images` is non-empty (includes any draw
    /// attachments merged in so `local_accesses()` stays a single unified iterator).
    storage_effects: Option<Arc<TextureEffects>>,
}

impl Launch {
    #[inline]
    pub(crate) fn guest_summary(&self) -> GuestSummary {
        self.guest_summary
    }
    #[inline]
    pub(crate) fn clean_accepted_gen(&self) -> u64 {
        self.clean_accepted_gen.load(Ordering::Relaxed)
    }
    #[inline]
    pub(crate) fn mark_clean_accepted(&self, generation: u64) {
        self.clean_accepted_gen.store(generation, Ordering::Relaxed);
    }
    pub(crate) fn kind(&self) -> &'static str {
        match self.action {
            Action::Dispatch(_) => "dispatch",
            Action::Indirect(_) => "dispatch_indirect",
            Action::Draw(_) => "draw",
        }
    }
    pub(crate) fn shader_storage_writes(&self) -> bool {
        self.buffer_writes || self.resources.shader_writes()
    }
    #[inline]
    pub(crate) fn reads_sampled_images(&self) -> bool {
        self.pipeline.0.reads_sampled_images
    }
    #[inline]
    pub(crate) fn shader_stages(&self) -> vk::PipelineStageFlags2 {
        self.buffer_stages
    }

    pub(crate) fn probe_pipeline(&self) -> (&Pipeline, Option<[u32; 3]>) {
        let groups = match self.action {
            Action::Dispatch(groups) => Some(groups),
            _ => None,
        };
        (&self.pipeline, groups)
    }

    pub(crate) fn local_accesses(&self) -> Option<crate::TextureEffectRows<'_>> {
        if let Some(effects) = &self.storage_effects {
            return Some(crate::TextureEffectRows::from(effects));
        }
        self.resources.accesses(self.draw())
    }

    pub(crate) fn local_footprint(&self, f: &mut ImageFootprint) {
        for access in self
            .local_accesses()
            .into_iter()
            .flat_map(|rows| rows.iter())
        {
            f.add(
                access.surface,
                access.region,
                access.read,
                access.write,
                access.overwrite,
            );
        }
    }

    pub(crate) fn buffer_uses(&self) -> impl Iterator<Item = crate::hazards::UseRef<'_>> + Clone {
        buffers::uses(&self.packet, self.buffer_stages).chain(
            self.buffer_operands()
                .iter()
                .map(crate::hazards::Use::borrow),
        )
    }
    #[inline]
    pub(crate) fn visit_buffer_uses(&self, mut visit: impl FnMut(crate::hazards::UseRef<'_>)) {
        let _ = self.try_visit_buffer_uses(|use_| {
            visit(use_);
            std::ops::ControlFlow::<()>::Continue(())
        });
    }
    #[inline]
    pub(crate) fn try_visit_buffer_uses<B>(
        &self,
        mut visit: impl FnMut(crate::hazards::UseRef<'_>) -> std::ops::ControlFlow<B>,
    ) -> std::ops::ControlFlow<B> {
        buffers::try_visit_uses(&self.packet, self.buffer_stages, &mut visit)?;
        for operand in self.buffer_operands() {
            visit(operand.borrow())?;
        }
        std::ops::ControlFlow::Continue(())
    }
    pub(crate) fn input_groups(
        &self,
    ) -> impl Iterator<Item = &crate::physical::InputGroup> + Clone {
        buffers::groups(&self.packet).map(Arc::as_ref)
    }
    #[inline]
    pub(crate) fn visit_input_groups(&self, visit: impl FnMut(&crate::physical::InputGroup)) {
        buffers::visit_groups(&self.packet, visit);
    }
    #[inline]
    pub(crate) fn buffer_operands(&self) -> &[crate::hazards::Use] {
        &self.buffer_operands
    }
    pub(crate) fn buffer_scope(&self) -> crate::hazards::BufferScope {
        self.buffer_scope
    }
    pub(crate) fn readonly_storage(&self) -> bool {
        !self.buffer_scope.scope.write && !self.buffer_writes && !self.resources.shader_writes()
    }
    #[inline]
    pub(crate) fn is_indirect_compute(&self) -> bool {
        matches!(self.action, Action::Indirect(_))
    }
    #[inline]
    pub(crate) fn graphics_fingerprint(&self) -> Option<[u8; 8]> {
        self.pipeline.primary_graphics_fingerprint()
    }
    #[inline]
    pub(crate) fn compute_trace_info(&self) -> Option<(Option<[u8; 32]>, Option<[u32; 3]>)> {
        match &self.action {
            Action::Dispatch(groups) => Some((self.pipeline.0.compute_fingerprint, Some(*groups))),
            Action::Indirect(_) => Some((self.pipeline.0.compute_fingerprint, None)),
            Action::Draw(_) => None,
        }
    }
    pub(crate) fn physical_accesses(self: &Arc<Self>) -> crate::PhysicalAccesses {
        crate::PhysicalAccesses::launch(self)
    }
    pub(crate) fn image_uses(&self) -> &[ImageUse] {
        self.resources.images()
    }
    pub(crate) fn image_roles(&self) -> Option<&Arc<[ImageRole]>> {
        self.resources.image_roles()
    }
    pub(crate) fn attachment_stores(&self) -> crate::output::AttachmentStores {
        self.resources.attachment_stores()
    }

    pub(crate) fn execution_outputs(
        &self,
        mut visit: impl FnMut(&crate::TextureView, Option<crate::output::AttachmentSlot>, String),
    ) {
        if let Some(draw) = self.draw()
            && let Some(output) = &self.pipeline.0.output
        {
            use crate::output::AttachmentSlot::*;
            output.attachment_slots(draw, |slot, view, writes| {
                if writes {
                    let role = match slot {
                        Color(n) => format!("color-{n}"),
                        Depth => "depth".to_owned(),
                        Stencil => "stencil".to_owned(),
                    };
                    visit(view, Some(slot), role)
                }
            });
        }
        for img in &self.packet.storage_images {
            if img.write {
                visit(
                    &img.view,
                    None,
                    format!("storage-{}-{}", img.binding, img.element),
                );
            }
        }
    }

    pub(crate) fn diagnostic_sources(&self) -> &[[u8; 32]] {
        self.packet
            .diagnostic_sources
            .as_deref()
            .unwrap_or_default()
    }

    pub(crate) fn draw(&self) -> Option<&Draw> {
        match &self.action {
            Action::Draw(draw) => Some(draw),
            _ => None,
        }
    }

    pub(crate) fn resident_heap_identity(&self) -> Option<usize> {
        self.resources
            .bound()
            .and_then(|bound| bound.resident_heap_identity())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrawScope {
    Open,
    Continue,
    ReopenRate,
}

impl DrawScope {
    pub(crate) fn from_continued(continued: bool) -> Self {
        if continued {
            Self::Continue
        } else {
            Self::Open
        }
    }

    pub(crate) fn continued(self) -> bool {
        self == Self::Continue
    }
}

impl Recorder<'_> {
    fn launch(
        &mut self,
        p: &Pipeline,
        packet: ShaderPacket,
        action: Action,
        samples: Option<&crate::Samples>,
        plan: Option<&LaunchPlan>,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.ctx, &p.0.ctx) || samples.is_some_and(|s| !s.valid_on(self.ctx)) {
            return Err(Error::WrongDevice);
        }
        let graphics = matches!(&action, Action::Draw(_));
        if graphics != (p.0.point == vk::PipelineBindPoint::GRAPHICS) {
            return Err(Error::Invalid("wrong pipeline bind point"));
        }
        let (buffer_stages, buffer_writes, mut buffer_scope, mut guest_summary) =
            buffers::admit(self, &packet, p, graphics)?;
        let mut operands: smallvec::SmallVec<[crate::hazards::Use; 4]> = smallvec::SmallVec::new();
        match &action {
            Action::Indirect(s) => buffers::indirect(&mut operands, &mut buffer_scope, self, s)?,
            Action::Draw(d) => {
                d.check()?;
                if p.0.dynamic_vertex_input && d.vertex_input.is_none() {
                    return Err(Error::Invalid(
                        "dynamic graphics draw lacks a vertex input declaration",
                    ));
                }
                if let Some(declaration) = p.0.raster_values {
                    let values = d.raster_values.as_ref().ok_or(Error::Invalid(
                        "dynamic graphics draw lacks raster parameter operands",
                    ))?;
                    declaration.check(values, &p.0.ctx.caps)?;
                }
                p.0.output.as_ref().unwrap().check(d, &p.0)?;
                buffers::draw(
                    &mut operands,
                    &mut buffer_scope,
                    self,
                    d,
                    p.0.dynamic_vertex_input,
                )?;
                if d.targets()
                    .any(|v| !Arc::ptr_eq(self.ctx, &v.surface().0.ctx))
                {
                    return Err(Error::WrongDevice);
                }
            }
            _ => {}
        }
        let resources = LaunchPlan::prepare(plan, p, &packet, &action)?;
        let storage_effects = if packet.storage_images.is_empty() {
            None
        } else {
            let mut footprint = ImageFootprint::default();
            if let Action::Draw(draw) = &action
                && let Some(rows) = resources.accesses(Some(draw))
            {
                for row in rows.iter() {
                    footprint.add(row.surface, row.region, row.read, row.write, row.overwrite);
                }
            }
            for img in &packet.storage_images {
                footprint.view(
                    &img.view,
                    None,
                    u32::MAX,
                    img.view.info().aspects,
                    img.write,
                    img.overwrite,
                );
            }
            let rows = footprint.finish();
            (!rows.is_empty()).then(|| Arc::new(TextureEffects::new(rows)))
        };
        fold_guest_operands(&mut guest_summary, &operands);
        let launch = Arc::new(Launch {
            resources,
            storage_effects,
            samples: samples.cloned(),
            pipeline: p.clone(),
            packet,
            action,
            buffer_stages,
            buffer_writes,
            buffer_scope,
            buffer_operands: operands,
            guest_summary,
            clean_accepted_gen: AtomicU64::new(0),
        });
        self.ops.push(Op::Launch(launch));
        if !p.installed()
            && !self
                .pending
                .iter()
                .any(|pipeline| Arc::ptr_eq(&pipeline.0, &p.0))
        {
            self.pending.push(p.clone());
        }
        Ok(())
    }

    pub fn draw(&mut self, p: &Pipeline, packet: &ShaderPacket, d: &Draw) -> Result<(), Error> {
        self.launch(p, packet.clone(), Action::Draw(d.clone()), None, None)
    }

    pub fn guest_draw(
        &mut self,
        p: &Pipeline,
        packet: &ShaderPacket,
        d: &Draw,
        samples: Option<&crate::Samples>,
    ) -> Result<(), Error> {
        self.launch(p, packet.clone(), Action::Draw(d.clone()), samples, None)
    }

    /// Move an admitted invocation into the native source of its sealed draw site.
    pub fn guest_draw_planned(
        &mut self,
        plan: &LaunchPlan,
        pipeline: &Pipeline,
        packet: ShaderPacket,
        draw: Draw,
        samples: Option<&crate::Samples>,
    ) -> Result<(), Error> {
        self.launch(pipeline, packet, Action::Draw(draw), samples, Some(plan))
    }

    pub fn dispatch(
        &mut self,
        p: &Pipeline,
        packet: &ShaderPacket,
        groups: [u32; 3],
    ) -> Result<(), Error> {
        self.dispatch_with_plan(None, p, packet, groups)
    }

    pub fn dispatch_planned(
        &mut self,
        plan: &LaunchPlan,
        p: &Pipeline,
        packet: &ShaderPacket,
        groups: [u32; 3],
    ) -> Result<(), Error> {
        self.dispatch_with_plan(Some(plan), p, packet, groups)
    }

    fn dispatch_with_plan(
        &mut self,
        plan: Option<&LaunchPlan>,
        p: &Pipeline,
        packet: &ShaderPacket,
        groups: [u32; 3],
    ) -> Result<(), Error> {
        if groups
            .into_iter()
            .zip(self.ctx.caps.limits.max_compute_work_group_count)
            .any(|(n, max)| n > max)
        {
            return Err(Error::Invalid("dispatch exceeds device limits"));
        }
        self.launch(p, packet.clone(), Action::Dispatch(groups), None, plan)
    }

    pub fn dispatch_indirect(
        &mut self,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
    ) -> Result<(), Error> {
        self.dispatch_indirect_with_plan(None, p, packet, args)
    }

    pub fn dispatch_indirect_planned(
        &mut self,
        plan: &LaunchPlan,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
    ) -> Result<(), Error> {
        self.dispatch_indirect_with_plan(Some(plan), p, packet, args)
    }

    fn dispatch_indirect_with_plan(
        &mut self,
        plan: Option<&LaunchPlan>,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
    ) -> Result<(), Error> {
        if args.span.offset % 4 != 0 {
            return Err(Error::Invalid("unaligned indirect dispatch"));
        }
        self.launch(
            p,
            packet.clone(),
            Action::Indirect(args.slice(0, 12)?),
            None,
            plan,
        )
    }
}
