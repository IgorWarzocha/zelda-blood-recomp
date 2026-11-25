use crate::{
    DescriptorMaterial, Draw, Error, MaterialBinding, PhysicalSlice, Pipeline, Recorder,
    ShaderPacket, commands::Op, descriptor::Bound,
};
use ash::vk;
use std::sync::Arc;
mod buffers;
mod diagnostic;
mod dispatch;
mod encode;
pub(crate) use dispatch::DispatchIdentity;
mod generated;
pub(crate) use generated::GeneratedIdentity;
mod images;
mod native_draw;
pub(crate) use native_draw::NativeDrawIdentity;
pub(crate) mod plan;
pub use plan::LaunchPlan;
mod window_trace;
pub(crate) use images::ImageUse;
#[derive(Clone)]
enum Action {
    Dispatch([u32; 3]),
    Indirect(PhysicalSlice),
    Draw(Draw),
}
impl Action {
    fn binding_layouts(&self) -> Option<&crate::DescriptorLayout> {
        match self {
            Self::Draw(draw) => Some(&draw.binding_layouts),
            _ => None,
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
    buffer_operands: Option<Arc<[crate::hazards::Use]>>,
    resources: plan::Invocation,
    plan: Option<plan::WeakPlan>,
    predicate: std::sync::OnceLock<Result<(), &'static str>>,
    generated: std::sync::OnceLock<Result<crate::generated::Shape, &'static str>>,
    native_state: std::sync::OnceLock<Option<Arc<GeneratedIdentity>>>,
}
impl Launch {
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

    pub(crate) fn imported_readonly_storage(&self) -> impl Iterator<Item = &PhysicalSlice> + '_ {
        self.packet.uses.iter().filter_map(|usage| {
            let range = &usage.range;
            range
                .span
                .buffer
                .memory
                .block
                .imported_readonly()
                .then_some(range)
        })
    }

    pub(crate) fn materials(&self) -> &[Option<DescriptorMaterial>; 8] {
        &self.packet.materials
    }

    pub(crate) fn probe_pipeline(&self) -> (&Pipeline, Option<[u32; 3]>) {
        let groups = match self.action {
            Action::Dispatch(groups) => Some(groups),
            _ => None,
        };
        (&self.pipeline, groups)
    }
    pub(crate) fn qualifiers(&self) -> &[Arc<dyn crate::TextureQualifier>] {
        &self.packet.qualifiers
    }
    pub(crate) fn needs_materials(&self) -> bool {
        self.packet
            .materials
            .iter()
            .flatten()
            .any(|m| m.ordered_count() != 0)
    }

    pub(crate) fn predicate_ready(&self) -> Result<(), &'static str> {
        if !self.needs_materials() {
            // The original invocation already owns its checked native binding.
            return Ok(());
        }
        *self.predicate.get_or_init(|| {
            self.pipeline
                .predicate_materials(&self.packet.materials, self.action.binding_layouts())
        })
    }

    pub(crate) fn bind_materials(&self, resolved: &[MaterialBinding]) -> Result<Arc<Self>, Error> {
        let mut choices = resolved.iter();
        let mut packet = self.packet.clone();
        for material in packet.materials.iter_mut().flatten() {
            if material.ordered_count() != 0 {
                let binding = choices
                    .next()
                    .filter(|b| b.source.identity() == material.identity())
                    .ok_or(Error::Invalid("missing ordered launch material"))?;
                *material = binding.resolved.clone();
            }
        }
        if choices.next().is_some() {
            return Err(Error::Invalid("surplus ordered launch material"));
        }
        packet.qualifiers.clear();
        let plan = self.plan.as_ref().and_then(plan::WeakPlan::upgrade);
        let resources =
            self.resources
                .rebind(plan.as_ref(), &self.pipeline, &packet, &self.action)?;
        Ok(Arc::new(Self {
            resources,
            plan: self.plan.clone(),
            predicate: Default::default(),
            generated: Default::default(),
            native_state: Default::default(),
            samples: self.samples.clone(),
            pipeline: self.pipeline.clone(),
            packet,
            action: self.action.clone(),
            buffer_stages: self.buffer_stages,
            buffer_writes: self.buffer_writes,
            buffer_scope: self.buffer_scope,
            buffer_operands: self.buffer_operands.clone(),
        }))
    }
    /// A gated selection is lent only to the original source/material choice.
    /// Compare retained owners; do not rebuild descriptor rows or native binds.
    pub(crate) fn matches_materials(&self, original: &Self, resolved: &[MaterialBinding]) -> bool {
        if self.packet.materials.iter().flatten().count()
            != original.packet.materials.iter().flatten().count()
        {
            return false;
        }
        let mut choices = resolved.iter();
        self.packet
            .materials
            .iter()
            .flatten()
            .zip(original.packet.materials.iter().flatten())
            .all(|(bound, source)| {
                let expected = if source.ordered_count() == 0 {
                    source
                } else {
                    let Some(choice) = choices
                        .next()
                        .filter(|choice| choice.source.identity() == source.identity())
                    else {
                        return false;
                    };
                    choice.material()
                };
                bound.identity() == expected.identity()
            })
            && choices.next().is_none()
    }

    pub(crate) fn local_accesses(&self) -> &Arc<crate::TextureEffects> {
        self.resources.accesses()
    }
    pub(crate) fn local_footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
        for access in self.resources.accesses().accesses() {
            f.add(
                &access.surface,
                access.region,
                access.read,
                access.write,
                access.overwrite,
            );
        }
    }
    pub(crate) fn buffer_uses(&self) -> impl Iterator<Item = crate::hazards::UseRef<'_>> + Clone {
        buffers::uses(&self.packet, self.buffer_stages).chain(
            self.buffer_operands
                .iter()
                .flat_map(|rows| rows.iter().map(crate::hazards::Use::borrow)),
        )
    }
    pub(crate) fn buffer_scope(&self) -> crate::hazards::BufferScope {
        self.buffer_scope
    }
    pub(crate) fn readonly_storage(&self) -> bool {
        !self.buffer_scope.scope.write && !self.resources.shader_writes()
    }
    pub(crate) fn physical_accesses(self: &Arc<Self>) -> crate::PhysicalAccesses {
        crate::PhysicalAccesses::launch(self)
    }
    pub(crate) fn image_uses(&self) -> &[ImageUse] {
        self.resources.images()
    }
    pub(crate) fn image_owner(&self) -> Option<&Arc<[ImageUse]>> {
        self.resources.binding().map(|binding| &binding.images)
    }
    pub(crate) fn attachment_stores(&self) -> crate::output::AttachmentStores {
        self.resources.attachment_stores()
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
        match self.resources.bound().map(Arc::as_ref) {
            Some(Bound::Heap(heap)) => heap.snapshot.resident_heap_identity(),
            _ => None,
        }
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
        packet: &ShaderPacket,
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
        for check in packet.null_checks.iter().flat_map(|checks| checks.iter()) {
            check.record(self)?;
        }
        let (buffer_stages, buffer_writes, mut buffer_scope) =
            buffers::admit(self, packet, p, graphics)?;
        let mut operands = Vec::new();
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
        let resources = LaunchPlan::prepare(plan, p, packet, &action)?;
        self.ops.push(Op::Launch(Arc::new(Launch {
            resources,
            plan: plan.map(LaunchPlan::downgrade),
            predicate: Default::default(),
            generated: Default::default(),
            native_state: Default::default(),
            samples: samples.cloned(),
            pipeline: p.clone(),
            packet: packet.clone(),
            action,
            buffer_stages,
            buffer_writes,
            buffer_scope,
            buffer_operands: (!operands.is_empty()).then(|| operands.into()),
        })));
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
        self.launch(p, packet, Action::Draw(d.clone()), None, None)
    }
    pub fn guest_draw(
        &mut self,
        p: &Pipeline,
        packet: &ShaderPacket,
        d: &Draw,
        samples: Option<&crate::Samples>,
    ) -> Result<(), Error> {
        self.launch(p, packet, Action::Draw(d.clone()), samples, None)
    }
    /// Bind one invocation to the immutable native plan of its sealed draw site.
    pub fn guest_draw_planned(
        &mut self,
        plan: &LaunchPlan,
        pipeline: &Pipeline,
        packet: &ShaderPacket,
        draw: &Draw,
        samples: Option<&crate::Samples>,
    ) -> Result<(), Error> {
        self.launch(
            pipeline,
            packet,
            Action::Draw(draw.clone()),
            samples,
            Some(plan),
        )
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
        self.launch(p, packet, Action::Dispatch(groups), None, plan)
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
        self.launch(p, packet, Action::Indirect(args.slice(0, 12)?), None, plan)
    }
}
