use crate::{
    DescriptorMaterial, Draw, Error, MaterialBinding, PhysicalSlice, Pipeline, Recorder,
    ShaderPacket, commands::Op, descriptor::Bound,
};
use ash::vk;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
mod buffers;
mod dispatch {
    //! An ordinary dispatch can be a fixed command in a mixed tape. Only the
    //! command arguments and native binding must match: indirect contents are
    //! read from the original device producer at execution, not at tape admission.
    use super::*;
    use crate::{allocation::Buffer, pipeline::Installed};
    use std::sync::Weak;

    pub(crate) struct DispatchIdentity {
        pipeline: Weak<Installed>,
        binding: Weak<plan::Binding>,
        roots: [u64; 8],
        arguments: Arguments,
    }

    enum Arguments {
        Direct([u32; 3]),
        Indirect(Weak<Buffer>, u64),
    }

    impl DispatchIdentity {
        pub(crate) fn capture(launch: &Launch) -> Option<Self> {
            let arguments = match launch.action {
                Action::Dispatch(groups, _) => Arguments::Direct(groups),
                Action::Indirect(ref slice, _) => {
                    Arguments::Indirect(Arc::downgrade(&slice.span.buffer), slice.span.offset)
                }
                Action::Draw(_) => return None,
            };
            Some(Self {
                pipeline: Arc::downgrade(&launch.pipeline.0),
                binding: Arc::downgrade(launch.resources.binding()?),
                roots: launch.packet.roots,
                arguments,
            })
        }

        pub(crate) fn live(&self) -> bool {
            self.pipeline.strong_count() != 0
                && self.binding.strong_count() != 0
                && match &self.arguments {
                    Arguments::Direct(_) => true,
                    Arguments::Indirect(buffer, _) => buffer.strong_count() != 0,
                }
        }

        pub(crate) fn matches(&self, launch: &Launch) -> bool {
            self.pipeline.as_ptr() == Arc::as_ptr(&launch.pipeline.0)
                && launch
                    .resources
                    .binding()
                    .is_some_and(|binding| self.binding.as_ptr() == Arc::as_ptr(binding))
                && self.roots == launch.packet.roots
                && match (&self.arguments, &launch.action) {
                    (Arguments::Direct(old), Action::Dispatch(new, _)) => old == new,
                    (Arguments::Indirect(buffer, offset), Action::Indirect(slice, _)) => {
                        buffer.as_ptr() == Arc::as_ptr(&slice.span.buffer)
                            && *offset == slice.span.offset
                    }
                    _ => false,
                }
        }
    }
}
mod diagnostic;
pub(crate) use diagnostic::{ExecutionProbe, ExecutionStatistics};
mod encode;
pub(crate) use dispatch::DispatchIdentity;
mod generated;
pub(crate) use generated::GeneratedIdentity;
mod images;
mod native_draw;
pub(crate) use native_draw::NativeDrawIdentity;
pub(crate) mod plan;
pub(crate) use images::{ImageRole, ImageUse};
pub use plan::LaunchPlan;
#[derive(Clone)]
enum Action {
    Dispatch([u32; 3], Option<crate::DescriptorLayout>),
    Indirect(PhysicalSlice, Option<crate::DescriptorLayout>),
    Draw(Draw),
}
impl Action {
    fn binding_layouts(&self) -> Option<&crate::DescriptorLayout> {
        match self {
            Self::Draw(draw) => Some(&draw.binding_layouts),
            Self::Dispatch(_, layout) | Self::Indirect(_, layout) => layout.as_ref(),
        }
    }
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

fn summarize_guest(packet: &ShaderPacket, operands: &[crate::hazards::Use]) -> GuestSummary {
    let mut summary = GuestSummary {
        min_addr: u64::MAX,
        max_addr: 0,
        buckets: [0; 4],
        has_envelope: false,
        known_complete: true,
        writes: false,
        any_access: false,
        has_non_guest: false,
    };
    for group in buffers::groups(packet) {
        if group.has_non_guest_effect() {
            summary.has_non_guest = true;
        }
        if !group.has_guest_access() {
            continue;
        }
        summary.any_access = true;
        if group.has_guest_writes() {
            summary.writes = true;
        }
        summary.buckets =
            crate::physical::inputs::buckets_or(summary.buckets, group.guest_buckets());
        if let Some(env) = group.guest_envelope() {
            if !env.is_empty() {
                summary.min_addr = summary.min_addr.min(env.start);
                summary.max_addr = summary.max_addr.max(env.end);
                summary.has_envelope = true;
            }
        } else {
            summary.known_complete = false;
        }
    }
    fold_guest_operands(&mut summary, operands);
    summary
}

fn classify_materials(packet: &ShaderPacket) -> (bool, bool) {
    let mut needs = false;
    let mut has = false;
    for m in packet.materials.iter().flatten() {
        if m.ordered_count() != 0 {
            needs = true;
            has = true;
            break;
        }
        if !has && m.texture_accesses().len() != 0 {
            has = true;
        }
    }
    (needs, has)
}

pub(crate) struct Launch {
    pub samples: Option<crate::Samples>,
    pipeline: Pipeline,
    packet: ShaderPacket,
    action: Action,
    buffer_stages: vk::PipelineStageFlags2,
    buffer_writes: bool,
    needs_materials: bool,
    has_materials: bool,
    buffer_scope: crate::hazards::BufferScope,
    buffer_operands: smallvec::SmallVec<[crate::hazards::Use; 4]>,
    guest_summary: GuestSummary,
    clean_accepted_gen: AtomicU64,
    resources: plan::Invocation,
    plan: Option<plan::WeakPlan>,
    generated: std::sync::OnceLock<Result<crate::generated::Shape, &'static str>>,
    native_state: std::sync::OnceLock<Option<Arc<GeneratedIdentity>>>,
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
            Action::Dispatch(..) => "dispatch",
            Action::Indirect(..) => "dispatch_indirect",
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
                .imported_readonly()
                .then_some(range)
        })
    }

    pub(crate) fn materials(&self) -> &[Option<DescriptorMaterial>; 8] {
        &self.packet.materials
    }

    pub(crate) fn probe_pipeline(&self) -> (&Pipeline, Option<[u32; 3]>) {
        let groups = match self.action {
            Action::Dispatch(groups, _) => Some(groups),
            _ => None,
        };
        (&self.pipeline, groups)
    }
    pub(crate) fn qualifiers(&self) -> &[Arc<dyn crate::TextureQualifier>] {
        &self.packet.qualifiers
    }
    #[inline]
    pub(crate) fn needs_materials(&self) -> bool {
        self.needs_materials
    }

    #[inline]
    pub(crate) fn has_materials(&self) -> bool {
        self.has_materials
    }

    pub(crate) fn bind_materials(&self, resolved: &[MaterialBinding]) -> Result<Arc<Self>, Error> {
        let mut choices = resolved.iter();
        let mut packet = self.packet.clone();
        for material in packet.materials.iter_mut().flatten() {
            if material.ordered_count() != 0 {
                let binding = choices
                    .next()
                    .filter(|b| b.matches_source(material))
                    .ok_or(Error::Invalid("missing ordered launch material"))?;
                *material = binding.material().clone();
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
        let guest_summary = summarize_guest(&packet, self.buffer_operands());
        let (needs_materials, has_materials) = classify_materials(&packet);
        Ok(Arc::new(Self {
            resources,
            plan: self.plan.clone(),
            generated: Default::default(),
            native_state: Default::default(),
            samples: self.samples.clone(),
            pipeline: self.pipeline.clone(),
            packet,
            action: self.action.clone(),
            buffer_stages: self.buffer_stages,
            buffer_writes: self.buffer_writes,
            needs_materials,
            has_materials,
            buffer_scope: self.buffer_scope,
            buffer_operands: self.buffer_operands.clone(),
            guest_summary,
            clean_accepted_gen: AtomicU64::new(0),
        }))
    }
    pub(crate) fn local_accesses(&self) -> Option<crate::TextureEffectRows<'_>> {
        self.resources.accesses(self.draw())
    }
    pub(crate) fn local_footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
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
        matches!(self.action, Action::Indirect(..))
    }
    #[inline]
    pub(crate) fn graphics_fingerprint(&self) -> Option<[u8; 8]> {
        self.pipeline.primary_graphics_fingerprint()
    }
    #[inline]
    pub(crate) fn compute_trace_info(&self) -> Option<(Option<[u8; 32]>, Option<[u32; 3]>)> {
        match &self.action {
            Action::Dispatch(groups, _) => {
                Some((self.pipeline.0.compute_fingerprint, Some(*groups)))
            }
            Action::Indirect(_, _) => Some((self.pipeline.0.compute_fingerprint, None)),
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

    /// Only actual admitted image descriptors and effective attachment roles,
    /// not the merged whole-surface dependency summary.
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
        for (stage, material) in self.packet.materials.iter().enumerate() {
            if let Some(material) = material {
                for (binding, element, view) in material.written_texture_descriptors() {
                    visit(view, None, format!("storage-{stage}-{binding}-{element}"));
                }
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
        for check in packet.null_checks.iter().flat_map(|checks| checks.iter()) {
            check.record(self)?;
        }
        let (buffer_stages, buffer_writes, mut buffer_scope, mut guest_summary) =
            buffers::admit(self, &packet, p, graphics)?;
        let mut operands: smallvec::SmallVec<[crate::hazards::Use; 4]> = smallvec::SmallVec::new();
        match &action {
            Action::Indirect(s, _) => buffers::indirect(&mut operands, &mut buffer_scope, self, s)?,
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
        fold_guest_operands(&mut guest_summary, &operands);
        let (needs_materials, has_materials) = classify_materials(&packet);
        let launch = Arc::new(Launch {
            resources,
            plan: plan.map(LaunchPlan::downgrade),
            generated: Default::default(),
            native_state: Default::default(),
            samples: samples.cloned(),
            pipeline: p.clone(),
            packet,
            action,
            buffer_stages,
            buffer_writes,
            needs_materials,
            has_materials,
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
        layout: Option<&crate::DescriptorLayout>,
    ) -> Result<(), Error> {
        self.dispatch_with_plan(None, p, packet, groups, layout)
    }

    pub fn dispatch_planned(
        &mut self,
        plan: &LaunchPlan,
        p: &Pipeline,
        packet: &ShaderPacket,
        groups: [u32; 3],
        layout: &crate::DescriptorLayout,
    ) -> Result<(), Error> {
        self.dispatch_with_plan(Some(plan), p, packet, groups, Some(layout))
    }

    fn dispatch_with_plan(
        &mut self,
        plan: Option<&LaunchPlan>,
        p: &Pipeline,
        packet: &ShaderPacket,
        groups: [u32; 3],
        layout: Option<&crate::DescriptorLayout>,
    ) -> Result<(), Error> {
        if groups
            .into_iter()
            .zip(self.ctx.caps.limits.max_compute_work_group_count)
            .any(|(n, max)| n > max)
        {
            return Err(Error::Invalid("dispatch exceeds device limits"));
        }
        self.launch(
            p,
            packet.clone(),
            Action::Dispatch(groups, layout.filter(|_| p.0.heap.is_some()).cloned()),
            None,
            plan,
        )
    }
    pub fn dispatch_indirect(
        &mut self,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
        layout: &crate::DescriptorLayout,
    ) -> Result<(), Error> {
        self.dispatch_indirect_with_plan(None, p, packet, args, Some(layout))
    }

    pub fn dispatch_indirect_planned(
        &mut self,
        plan: &LaunchPlan,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
        layout: &crate::DescriptorLayout,
    ) -> Result<(), Error> {
        self.dispatch_indirect_with_plan(Some(plan), p, packet, args, Some(layout))
    }

    fn dispatch_indirect_with_plan(
        &mut self,
        plan: Option<&LaunchPlan>,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
        layout: Option<&crate::DescriptorLayout>,
    ) -> Result<(), Error> {
        if args.span.offset % 4 != 0 {
            return Err(Error::Invalid("unaligned indirect dispatch"));
        }
        self.launch(
            p,
            packet.clone(),
            Action::Indirect(
                args.slice(0, 12)?,
                layout.filter(|_| p.0.heap.is_some()).cloned(),
            ),
            None,
            plan,
        )
    }
}
