use crate::{
    DescriptorMaterial, Draw, Error, MaterialBinding, PhysicalSlice, Pipeline, Recorder,
    ShaderPacket, Surface, commands::Op, descriptor::Bound,
};
use ash::vk;
use std::sync::Arc;
mod buffers;
mod images;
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
    fn binding_layouts(&self) -> Option<&Arc<[crate::BindingLayout]>> {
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
    resources: plan::Invocation,
    plan: Option<plan::WeakPlan>,
}
impl Launch {
    pub(crate) fn kind(&self) -> &'static str {
        match self.action {
            Action::Dispatch(_) => "dispatch",
            Action::Indirect(_) => "dispatch_indirect",
            Action::Draw(_) => "draw",
        }
    }
    pub(crate) fn diagnostic(&self) -> String {
        use std::fmt::Write as _;
        let mut label = format!("pipeline={:x}", self.pipeline.identity());
        if let Some(fingerprint) = self.pipeline.0.compute_fingerprint {
            label.push_str(" artifact=");
            for byte in fingerprint {
                let _ = write!(label, "{byte:02x}");
            }
        }
        self.pipeline.append_shader_identities(&mut label);
        match &self.action {
            Action::Dispatch([x, y, z]) => {
                let _ = write!(label, " groups={x}x{y}x{z}");
            }
            Action::Indirect(_) => label.push_str(" groups=indirect"),
            Action::Draw(draw) => {
                let area = draw.area;
                let scissor = draw.scissor;
                let _ = write!(
                    label,
                    " draw_area={}x{} draw_offset={},{} scissor={}x{} vertex_bindings={}",
                    area.extent.width,
                    area.extent.height,
                    area.offset.x,
                    area.offset.y,
                    scissor.extent.width,
                    scissor.extent.height,
                    draw.vertices.len()
                );
                match &draw.args {
                    crate::DrawArgs::Direct {
                        count,
                        instances,
                        first,
                        first_instance,
                    } => {
                        let _ = write!(
                            label,
                            " draw=direct count={count} instances={instances} first={first} first_instance={first_instance}"
                        );
                    }
                    crate::DrawArgs::Indexed {
                        count,
                        instances,
                        first,
                        vertex_offset,
                        first_instance,
                    } => {
                        let _ = write!(
                            label,
                            " draw=indexed count={count} instances={instances} first={first} vertex_offset={vertex_offset} first_instance={first_instance}"
                        );
                    }
                    crate::DrawArgs::Indirect {
                        source,
                        indexed,
                        count,
                        stride,
                    } => {
                        let _ = write!(
                            label,
                            " draw=indirect indexed={indexed} indirect_count={count} indirect_stride={stride} indirect_address={:x}",
                            source.address()
                        );
                    }
                    crate::DrawArgs::Mesh { groups: [x, y, z] } => {
                        let _ = write!(label, " draw=mesh groups={x}x{y}x{z}");
                    }
                    crate::DrawArgs::MeshIndirect { source } => {
                        let _ = write!(
                            label,
                            " draw=mesh_indirect indirect_address={:x}",
                            source.address()
                        );
                    }
                }
            }
        }
        let mut count = [0, 0];
        self.images(|surface, write| {
            let i = usize::from(write);
            count[i] += 1;
            if count[i] <= 6 {
                let image = &surface.0;
                let [w, h, d] = image.info.extent;
                let access = if write { "image_write" } else { "image_read" };
                let _ = write!(
                    label,
                    " {access}={:x}:{w}x{h}x{d}:{:?}:samples{}",
                    surface.identity(),
                    image.format,
                    image.info.samples
                );
            }
        });
        let _ = write!(label, " image_reads={} image_writes={}", count[0], count[1]);
        label
    }
    pub(crate) fn shader_storage_writes(&self) -> bool {
        self.resources.shader_writes()
    }

    pub(crate) fn materials(&self) -> &Arc<[DescriptorMaterial]> {
        &self.packet.materials
    }

    pub(crate) fn probe_pipeline(&self) -> (&Pipeline, Option<[u32; 3]>) {
        let groups = match self.action {
            Action::Dispatch(groups) => Some(groups),
            _ => None,
        };
        (&self.pipeline, groups)
    }
    pub(crate) fn qualifiers(&self) -> &Arc<[Arc<dyn crate::TextureQualifier>]> {
        &self.packet.qualifiers
    }
    pub(crate) fn needs_materials(&self) -> bool {
        self.packet.materials.iter().any(|m| m.ordered_count() != 0)
    }

    pub(crate) fn bind_materials(&self, resolved: &[MaterialBinding]) -> Result<Arc<Self>, Error> {
        let mut choices = resolved.iter();
        let mut packet = self.packet.clone();
        packet.materials = self
            .packet
            .materials
            .iter()
            .map(|material| {
                if material.ordered_count() == 0 {
                    return Ok::<_, Error>(material.clone());
                }
                let binding = choices
                    .next()
                    .filter(|b| b.source.identity() == material.identity())
                    .ok_or(Error::Invalid("missing ordered launch material"))?;
                Ok(binding.resolved.clone())
            })
            .collect::<Result<_, _>>()?;
        if choices.next().is_some() {
            return Err(Error::Invalid("surplus ordered launch material"));
        }
        packet.qualifiers = Arc::default();
        let plan = self.plan.as_ref().and_then(plan::WeakPlan::upgrade);
        let resources =
            self.resources
                .rebind(plan.as_ref(), &self.pipeline, &packet, &self.action)?;
        Ok(Arc::new(Self {
            resources,
            plan: self.plan.clone(),
            samples: self.samples.clone(),
            pipeline: self.pipeline.clone(),
            packet,
            action: self.action.clone(),
        }))
    }
    pub(crate) fn local_accesses(&self) -> &Arc<[crate::TextureAccess]> {
        self.resources.accesses()
    }
    pub(crate) fn local_footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
        for access in self.resources.accesses().iter() {
            f.add(
                &access.surface,
                access.region,
                access.read,
                access.write,
                access.overwrite,
            );
        }
    }
    pub(crate) fn buffer_uses(&self) -> &[crate::hazards::Use] {
        self.resources.buffers()
    }
    pub fn images(&self, mut visit: impl FnMut(&Surface, bool)) {
        for image in self.resources.images().iter() {
            visit(&image.surface, image.guest_write);
        }
    }

    pub(crate) fn image_uses(&self) -> &[ImageUse] {
        self.resources.images()
    }

    pub(crate) fn draw(&self) -> Option<&Draw> {
        match &self.action {
            Action::Draw(draw) => Some(draw),
            _ => None,
        }
    }

    pub(crate) fn physical_image_writes(&self, mut visit: impl FnMut(&Surface)) {
        for image in self
            .resources
            .images()
            .iter()
            .filter(|image| image.writes())
        {
            visit(&image.surface);
        }
    }

    pub(crate) fn resident_heap_identity(&self) -> Option<usize> {
        match self.resources.bound().map(Arc::as_ref) {
            Some(Bound::Heap(heap)) => heap.snapshot.resident_heap_identity(),
            _ => None,
        }
    }

    pub fn encode(
        &self,
        cmd: vk::CommandBuffer,
        continue_rendering: bool,
        same_resident_heap: bool,
        before_draw: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let p = &self.pipeline.0;
        if p.heap.is_some()
            && !matches!(
                self.resources.bound().map(Arc::as_ref),
                Some(Bound::Heap(_))
            )
        {
            return Err(Error::Invalid(
                "unresolved descriptor heap at native encoding",
            ));
        }
        let handle = self
            .pipeline
            .executable()?
            .ok_or(Error::Invalid("unresolved executable at native encoding"))?;
        let vk = &p.ctx.vk;
        if let Action::Draw(d) = &self.action
            && !continue_rendering
            && let Some(rate) = &d.rate
        {
            rate.convert(cmd)
        }
        unsafe {
            vk.cmd_bind_pipeline(cmd, p.point, handle);
            let roots = &*self.packet.roots.as_ptr().cast::<[u8; 64]>();
            match self.resources.bound().map(Arc::as_ref) {
                Some(Bound::Heap(heap)) => heap.snapshot.bind(cmd, roots, same_resident_heap),
                set => {
                    if let Some(Bound::Set(set)) = set {
                        vk.cmd_bind_descriptor_sets(cmd, p.point, p.layout, 0, &[set.set], &[]);
                    }
                    vk.cmd_push_constants(cmd, p.layout, p.stages, 0, roots);
                }
            }
            match &self.action {
                Action::Dispatch([x, y, z]) => vk.cmd_dispatch(cmd, *x, *y, *z),
                Action::Indirect(s) => {
                    vk.cmd_dispatch_indirect(cmd, s.span.buffer.handle, s.span.offset)
                }
                Action::Draw(d) => {
                    if !continue_rendering {
                        d.begin(&p.ctx, cmd);
                    }
                    before_draw()?;
                    d.encode(&p.ctx, cmd, p.dynamic_vertex_input);
                }
            }
        }
        Ok(())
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
        for check in packet.null_checks.iter() {
            check.record(self)?;
        }
        for u in packet.uses.iter() {
            self.attach(&u.range, true, u.write, false)?
        }
        for stage in packet.materials.iter() {
            for u in stage.buffers() {
                self.attach(&u.range, true, u.write, false)?
            }
        }
        match &action {
            Action::Indirect(s) => self.attach(s, true, false, false)?,
            Action::Draw(d) => {
                d.check()?;
                if p.0.dynamic_vertex_input && d.vertex_input.is_none() {
                    return Err(Error::Invalid(
                        "dynamic graphics draw lacks a vertex input declaration",
                    ));
                }
                p.0.output.as_ref().unwrap().check(d, &p.0)?;
                for s in d.inputs() {
                    self.attach(s, true, false, false)?
                }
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
            samples: samples.cloned(),
            pipeline: p.clone(),
            packet: packet.clone(),
            action,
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
        if groups
            .into_iter()
            .zip(self.ctx.caps.limits.max_compute_work_group_count)
            .any(|(n, max)| n > max)
        {
            return Err(Error::Invalid("dispatch exceeds device limits"));
        }
        self.launch(p, packet, Action::Dispatch(groups), None, None)
    }
    pub fn dispatch_indirect(
        &mut self,
        p: &Pipeline,
        packet: &ShaderPacket,
        args: &PhysicalSlice,
    ) -> Result<(), Error> {
        if args.span.offset % 4 != 0 {
            return Err(Error::Invalid("unaligned indirect dispatch"));
        }
        self.launch(p, packet, Action::Indirect(args.slice(0, 12)?), None, None)
    }
}
