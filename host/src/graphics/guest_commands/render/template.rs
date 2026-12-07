//! Recorder-owned draw procedure, separate from each admitted invocation.
mod stages;
use super::*;
use crate::graphics::{
    guest_commands::{
        graphics::Targets,
        list::{LaunchOperands, LocalOwners, OwnedGraphicsProjection, Realization},
    },
    guest_memory::DescriptorPool,
    guest_shaders::{
        BindingRead, StageInvocation, StageInvocationRequest, StageProcedure, StageProcedures,
        StageTemplate,
    },
};
use shader::native::Source;
pub(in crate::graphics::guest_commands) use stages::DrawSources;
use std::sync::Mutex;

const CHUNK_TEMPLATE_CACHE_LEN: usize = 64;

struct CachedStageTemplate {
    source: Arc<Source>,
    interface: Arc<GraphicsInterface>,
    template: Arc<StageTemplate>,
}

struct LastLocalDraw {
    local: Arc<LocalOwners>,
    mesh: bool,
    attachments: Arc<Attachments>,
    area: vk::Rect2D,
    extent: [u32; 2],
    inputs: Arc<VertexLayout>,
    alpha_flags: u32,
    alpha_reference: u32,
    frag_interface: Arc<GraphicsInterface>,
}

struct ChunkCaptureState {
    active: bool,
    last_local: Option<LastLocalDraw>,
    last_targets: Option<(Arc<Targets>, Arc<Attachments>)>,
    last_vertex_layout: Option<Arc<VertexLayout>>,
    templates: [Option<CachedStageTemplate>; CHUNK_TEMPLATE_CACHE_LEN],
}

impl ChunkCaptureState {
    const fn new() -> Self {
        Self {
            active: false,
            last_local: None,
            last_targets: None,
            last_vertex_layout: None,
            templates: [const { None }; CHUNK_TEMPLATE_CACHE_LEN],
        }
    }

    fn clear(&mut self) {
        self.active = false;
        self.last_local = None;
        self.last_targets = None;
        self.last_vertex_layout = None;
        for slot in &mut self.templates {
            *slot = None;
        }
    }

    #[inline]
    fn template_slot(source: &Arc<Source>, interface: &Arc<GraphicsInterface>) -> usize {
        let mut h = (Arc::as_ptr(source) as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        h ^= (Arc::as_ptr(interface) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        ((h ^ (h >> 32)) as usize) & (CHUNK_TEMPLATE_CACHE_LEN - 1)
    }

    #[inline]
    fn peek_template(
        &self,
        source: &Arc<Source>,
        interface: &Arc<GraphicsInterface>,
    ) -> Option<Arc<StageTemplate>> {
        if !self.active {
            return None;
        }
        let slot = Self::template_slot(source, interface);
        self.templates[slot].as_ref().and_then(|entry| {
            (Arc::ptr_eq(&entry.source, source) && Arc::ptr_eq(&entry.interface, interface))
                .then(|| entry.template.clone())
        })
    }

    #[inline]
    fn remember_template(
        &mut self,
        source: &Arc<Source>,
        interface: &Arc<GraphicsInterface>,
        template: &Arc<StageTemplate>,
    ) {
        if !self.active {
            return;
        }
        let slot = Self::template_slot(source, interface);
        self.templates[slot] = Some(CachedStageTemplate {
            source: source.clone(),
            interface: interface.clone(),
            template: template.clone(),
        });
    }
}

thread_local! {
    static THREAD_CHUNK_CAPTURE: std::cell::RefCell<ChunkCaptureState> =
        const { std::cell::RefCell::new(ChunkCaptureState::new()) };
}

pub(in crate::graphics::guest_commands) struct ChunkCaptureGuard {
    prev_active: bool,
}

impl Drop for ChunkCaptureGuard {
    fn drop(&mut self) {
        if !self.prev_active {
            THREAD_CHUNK_CAPTURE.with(|cell| cell.borrow_mut().clear());
        }
    }
}

#[derive(Clone)]
pub(in crate::graphics::guest_commands) struct DrawTemplate {
    pub(super) native: nvn::LaunchPlan,
    pub(super) state: Arc<Mutex<State>>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) pipeline: pipelines::Retained,
    inputs: Option<Arc<VertexLayout>>,
    stages: [StageProcedures; 4],
}

impl Default for DrawTemplate {
    fn default() -> Self {
        Self {
            native: nvn::LaunchPlan::new(),
            state: Arc::new(Mutex::new(State::default())),
        }
    }
}

impl DrawTemplate {
    pub(in crate::graphics::guest_commands) fn knows_fragment(&self, source: &Arc<Source>) -> bool {
        self.state
            .try_lock()
            .map_or(true, |state| state.stages[1].knows_source(source))
    }

    pub(in crate::graphics::guest_commands) fn preview_fragment(
        &self,
        source: &Arc<Source>,
        operands: &LaunchOperands<'_>,
        launch: Launch,
        owner: &mut super::super::list::Realize<'_>,
    ) {
        let Some(targets) = operands.graphics().targets() else {
            return;
        };
        let alpha_flags = (operands.graphics().color().unwrap_or(COLOR) >> 12) & 15;
        let alpha_test = !matches!(alpha_flags, 0 | 8);
        let cold;
        let interface = if let Some(attachments) = targets.native.get() {
            owner.render.fragment_interface(attachments, alpha_test)
        } else {
            let Ok(formats) = Attachments::shader_formats(targets) else {
                return;
            };
            let mut interface = GraphicsInterface {
                alpha_test,
                ..GraphicsInterface::default()
            };
            interface.color_formats(formats);
            cold = Arc::new(interface);
            &cold
        };
        let Ok(procedure) = self.stage(1, source, interface, owner.shaders) else {
            return;
        };
        owner.shaders.preview_fragment(
            &procedure,
            owner.resources,
            &operands.bindings(1),
            launch,
            operands.textures(),
            operands.samplers(),
            owner.device.caps(),
            owner.recording_pool,
        );
    }

    pub(in crate::graphics::guest_commands) fn nominate_inputs(
        &self,
        generation: u64,
        receipt: std::sync::Weak<nvn::DormantReceipt>,
    ) {
        let mut sites = Vec::new();
        for stage in &self.state.lock().unwrap().stages {
            stage.extend_sites(&mut sites);
        }
        for site in sites {
            site.nominate(generation, receipt.clone());
        }
    }

    fn stage(
        &self,
        output: usize,
        source: &Arc<Source>,
        interface: &Arc<GraphicsInterface>,
        shaders: &guest_shaders::State,
    ) -> Result<Arc<StageProcedure>, BootFault> {
        if let Some(owner) = self.state.lock().unwrap().stages[output].lend(source, Some(interface))
        {
            return Ok(owner);
        }
        // The original procedure slot owns qualified source/IO variants; fresh
        // capture still supplies every bank, descriptor and pointer receipt.
        let program = shaders.stage_template(source.clone(), Some(interface.clone()))?;
        let (owner, retired) = self.state.lock().unwrap().stages[output].install(program, shaders);
        drop(retired);

        Ok(owner)
    }
}

pub(in crate::graphics::guest_commands) struct DrawInvocation {
    pub(in crate::graphics::guest_commands) stages: [Option<StageInvocation>; 4],
    pub(in crate::graphics::guest_commands) capture_error: Option<BootFault>,
    geometry: Geometry,
    graphics: OwnedGraphicsProjection,
    origin: Option<Origin>,
    template: DrawTemplate,
}

struct Origin {
    texture: u64,
    camera: guest_shaders::Range,
    directory: Option<DescriptorPool>,
}

impl DrawTemplate {
    pub(in crate::graphics::guest_commands) async fn capture_invocation(
        &self,
        sources: DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
    ) -> Result<Option<DrawInvocation>, BootFault> {
        let graphics = operands.graphics();
        if !sources.active {
            return Ok(None);
        }
        let next = sources.draw;
        let mesh = next.topology.is_none();
        if !mesh && (2..5).any(|slot| operands.source(slot).is_some()) {
            return Err(fault(
                "geometry/tessellation stage interface is not qualified for native NVN",
            ));
        }
        let retained = self.state.lock().unwrap().inputs.clone();
        let geometry = runtime.run(|owner| {
            owner
                .render
                .geometry(next, graphics, owner.device, retained.as_ref())
        })?;
        if retained
            .as_ref()
            .is_none_or(|prev| !Arc::ptr_eq(prev, &geometry.inputs))
        {
            self.state.lock().unwrap().inputs = Some(geometry.inputs.clone());
        }
        let mut stages: [Option<StageInvocation>; 4] = Default::default();
        let mut origin = None;
        let alpha_flags = (graphics.color().unwrap_or(COLOR) >> 12) & 15;
        let alpha_test = !matches!(alpha_flags, 0 | 8);
        let capture: Result<(), BootFault> = async {
            for input in runtime
                .run(|owner| stages::inputs(sources, owner.shaders))
                .into_iter()
                .flatten()
            {
                let input = input?;
                let procedure = runtime.run(|owner| {
                    let interface = if input.output == 1 {
                        owner
                            .render
                            .fragment_interface(&geometry.attachments, alpha_test)
                    } else {
                        &geometry.inputs.interface
                    };
                    self.stage(input.output, &input.source, interface, owner.shaders)
                })?;
                let bindings = operands.bindings(input.slot);
                let textures = operands.textures();
                let samplers = operands.samplers();
                let mut stage = runtime.run(|owner| {
                    owner.shaders.capture_template(
                        &procedure.program,
                        owner.device,
                        owner.resources,
                        StageInvocationRequest {
                            bindings: &bindings,
                            launch: input.launch,
                            site: &procedure.site,
                            words: RootWords {
                                flags: alpha_flags,
                                alpha_reference: graphics.alpha_ref().unwrap_or_default().to_bits(),
                                first_mesh_group: input.first_mesh_group,
                                ..RootWords::default()
                            }
                            .with_pools(textures, samplers, owner.device)?,
                            textures,
                            samplers,
                        },
                        owner.recording_pool,
                    )
                })?;
                stage
                    .admit_ordered_images(runtime.device, runtime.queue, runtime.reservation)
                    .await;
                stages[input.output] = Some(stage);
                if input.output == 1 && procedure.program.scene_origin_reader() {
                    // These are the scene reader's two actual operands. GPU byte
                    // admission remains at Marker::origin's original position.
                    origin = Some(Origin {
                        texture: bindings.texture(10)?,
                        camera: bindings.uniform(0)?,
                        directory: operands.textures().cloned(),
                    });
                }
            }
            Ok(())
        }
        .await;
        let capture_error = match capture {
            Err(error) if stages.iter().all(Option::is_none) => return Err(error),
            result => result.err(),
        };
        Ok(Some(DrawInvocation {
            stages,
            capture_error,
            geometry,
            graphics: operands.owned_graphics(),
            origin,
            template: self.clone(),
        }))
    }

    pub(in crate::graphics::guest_commands) fn begin_chunk_capture() -> ChunkCaptureGuard {
        let prev_active = THREAD_CHUNK_CAPTURE.with(|cell| {
            let mut state = cell.borrow_mut();
            let prev = state.active;
            if !prev {
                state.clear();
                state.active = true;
            }
            prev
        });
        ChunkCaptureGuard { prev_active }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::graphics::guest_commands) fn capture_invocation_inline(
        &self,
        sources: DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        local: Option<&Arc<LocalOwners>>,
        device: &mut Device,
        resources: &Resources,
        render: &Cache,
        shaders: &guest_shaders::State,
        recording_pool: &nvn::RecordingPool,
    ) -> Result<Option<DrawInvocation>, BootFault> {
        if !sources.active {
            return Ok(None);
        }
        let next = sources.draw;
        let mesh = next.topology.is_none();
        let topology = next
            .topology
            .unwrap_or(vk::PrimitiveTopology::TRIANGLE_LIST);

        let raw_inputs = stages::inputs(sources, shaders);
        let mut pre_templates: [Option<Arc<StageTemplate>>; 4] = Default::default();
        let mut peeked_templates = false;

        // Single TLS borrow for `last_local`, `last_targets`, `last_vertex_layout`,
        // AND chunk-local `StageTemplate` peeking when vertex layout is already warm!
        let (
            attachments,
            area,
            extent,
            alpha_flags,
            alpha_reference,
            frag_interface,
            pre_inputs,
            key_if_missing,
            record_local,
        ) = THREAD_CHUNK_CAPTURE.with(|cell| -> Result<_, BootFault> {
            let mut state = cell.borrow_mut();
            if state.active
                && let Some(local_arc) = local
                && let Some(prev) = state.last_local.as_ref()
                && prev.mesh == mesh
                && Arc::ptr_eq(&prev.local, local_arc)
            {
                let attachments = prev.attachments.clone();
                let area = prev.area;
                let extent = prev.extent;
                let alpha_flags = prev.alpha_flags;
                let alpha_reference = prev.alpha_reference;
                let frag_interface = prev.frag_interface.clone();
                let prev_inputs = prev.inputs.clone();
                for item in raw_inputs.iter().flatten() {
                    let Ok(input) = item else {
                        break;
                    };
                    let interface = if input.output == 1 {
                        &frag_interface
                    } else {
                        &prev_inputs.interface
                    };
                    pre_templates[input.output] = state.peek_template(&input.source, interface);
                }
                peeked_templates = true;
                return Ok((
                    attachments,
                    area,
                    extent,
                    alpha_flags,
                    alpha_reference,
                    frag_interface,
                    Some(prev_inputs),
                    None,
                    false,
                ));
            }
            let graphics = operands.graphics();
            if !mesh && (2..5).any(|slot| operands.source(slot).is_some()) {
                return Err(fault(
                    "geometry/tessellation stage interface is not qualified for native NVN",
                ));
            }
            let targets = graphics
                .targets()
                .ok_or_else(|| fault("NVN draw has no attachments in its resolved queue state"))?;
            let attachments = if state.active
                && let Some((prev_t, prev_a)) = state.last_targets.as_ref()
                && Arc::ptr_eq(prev_t, targets)
            {
                prev_a.clone()
            } else {
                let a = Attachments::get(device, targets)?;
                if state.active {
                    state.last_targets = Some((targets.clone(), a.clone()));
                }
                a
            };
            let area = attachments.area(graphics, device.caps())?;
            let extent = [area.extent.width, area.extent.height];
            let alpha_flags = (graphics.color().unwrap_or(COLOR) >> 12) & 15;
            let alpha_test = !matches!(alpha_flags, 0 | 8);
            let alpha_reference = graphics.alpha_ref().unwrap_or_default().to_bits();
            let frag_interface = render.fragment_interface(&attachments, alpha_test).clone();
            let key = Cache::vertex_key(mesh, graphics);
            let pre_inputs = if state.active {
                state
                    .last_vertex_layout
                    .as_ref()
                    .filter(|l| l.key == key)
                    .cloned()
            } else {
                None
            };
            Ok((
                attachments,
                area,
                extent,
                alpha_flags,
                alpha_reference,
                frag_interface,
                pre_inputs,
                Some(key),
                local.is_some(),
            ))
        })?;

        let mut mesh_words = None;
        let (args, index) = arguments::physical_args(device, next.command, &mut mesh_words)?;
        let mut lent: [Option<Arc<StageProcedure>>; 4] = Default::default();
        let mut missing_mask = 0u8;

        // Single lock on `self.state` for both warm hits and cold draws whose
        // StageTemplates are already in the chunk-local cache.
        let inputs = {
            let mut retired = [None, None, None, None];
            let mut state = self.state.lock().unwrap();
            let hit = if let Some(inputs) = pre_inputs {
                if state
                    .inputs
                    .as_ref()
                    .is_none_or(|prev| !Arc::ptr_eq(prev, &inputs))
                {
                    state.inputs = Some(inputs.clone());
                }
                Some(inputs)
            } else {
                let key = key_if_missing.unwrap();
                if let Some(existing) = state.inputs.as_ref().filter(|i| i.key == key) {
                    Some(existing.clone())
                } else if let Some(tls_hit) = geometry::thread_vertex_layout(&key) {
                    state.inputs = Some(tls_hit.clone());
                    Some(tls_hit)
                } else {
                    None
                }
            };
            let resolved = if let Some(inputs) = hit {
                inputs
            } else {
                drop(state);
                let resolved = render.resolve_vertex_layout(key_if_missing.unwrap(), device)?;
                state = self.state.lock().unwrap();
                state.inputs = Some(resolved.clone());
                resolved
            };
            if peeked_templates {
                for item in raw_inputs.iter().flatten() {
                    let Ok(input) = item else {
                        break;
                    };
                    let interface = if input.output == 1 {
                        &frag_interface
                    } else {
                        &resolved.interface
                    };
                    if let Some(procedure) =
                        state.stages[input.output].lend(&input.source, Some(interface))
                    {
                        lent[input.output] = Some(procedure);
                    } else if let Some(tmpl) = pre_templates[input.output].take() {
                        let (owner, ret) = state.stages[input.output].install(tmpl, shaders);
                        lent[input.output] = Some(owner);
                        retired[input.output] = Some(ret);
                    } else {
                        missing_mask |= 1u8 << input.output;
                    }
                }
            } else {
                THREAD_CHUNK_CAPTURE.with(|cell| {
                    let mut chunk = cell.borrow_mut();
                    for item in raw_inputs.iter().flatten() {
                        let Ok(input) = item else {
                            break;
                        };
                        let interface = if input.output == 1 {
                            &frag_interface
                        } else {
                            &resolved.interface
                        };
                        if let Some(procedure) =
                            state.stages[input.output].lend(&input.source, Some(interface))
                        {
                            lent[input.output] = Some(procedure);
                        } else if let Some(tmpl) = chunk.peek_template(&input.source, interface) {
                            let (owner, ret) = state.stages[input.output].install(tmpl, shaders);
                            lent[input.output] = Some(owner);
                            retired[input.output] = Some(ret);
                        } else {
                            missing_mask |= 1u8 << input.output;
                        }
                    }
                    if chunk.active {
                        if chunk
                            .last_vertex_layout
                            .as_ref()
                            .is_none_or(|prev| !Arc::ptr_eq(prev, &resolved))
                        {
                            chunk.last_vertex_layout = Some(resolved.clone());
                        }
                        if record_local && let Some(local_arc) = local {
                            chunk.last_local = Some(LastLocalDraw {
                                local: local_arc.clone(),
                                mesh,
                                attachments: attachments.clone(),
                                area,
                                extent,
                                inputs: resolved.clone(),
                                alpha_flags,
                                alpha_reference,
                                frag_interface: frag_interface.clone(),
                            });
                        }
                    }
                });
            }
            drop(state);
            drop(retired);
            resolved
        };

        // Batch-resolve and install any StageTemplates that missed both
        // `self.state` and the chunk cache under at most one extra lock.
        let mut stage_errors: [Option<BootFault>; 4] = Default::default();
        if missing_mask != 0 {
            let mut resolved_templates: [Option<Arc<StageTemplate>>; 4] = Default::default();
            let mut any_resolved = false;
            for item in raw_inputs.iter().flatten() {
                let Ok(input) = item else {
                    break;
                };
                if missing_mask & (1u8 << input.output) == 0 {
                    continue;
                }
                let interface = if input.output == 1 {
                    &frag_interface
                } else {
                    &inputs.interface
                };
                match shaders.stage_template(input.source.clone(), Some(interface.clone())) {
                    Ok(tmpl) => {
                        THREAD_CHUNK_CAPTURE.with(|cell| {
                            cell.borrow_mut()
                                .remember_template(&input.source, interface, &tmpl);
                        });
                        resolved_templates[input.output] = Some(tmpl);
                        any_resolved = true;
                    }
                    Err(error) => {
                        stage_errors[input.output] = Some(error);
                    }
                }
            }
            if any_resolved {
                let mut retired = [None, None, None, None];
                {
                    let mut state = self.state.lock().unwrap();
                    for output in 0..4 {
                        if let Some(tmpl) = resolved_templates[output].take() {
                            let (owner, ret) = state.stages[output].install(tmpl, shaders);
                            lent[output] = Some(owner);
                            retired[output] = Some(ret);
                        }
                    }
                }
                drop(retired);
            }
        }

        let geometry = Geometry {
            next,
            topology,
            attachments,
            area,
            extent,
            inputs,
            args,
            index,
            mesh_words,
        };
        let textures = operands.textures();
        let samplers = operands.samplers();
        let mut stages: [Option<StageInvocation>; 4] = Default::default();
        let mut origin = None;
        let capture: Result<(), BootFault> = (|| {
            for input in raw_inputs.into_iter().flatten() {
                let input = input?;
                let procedure = match lent[input.output].take() {
                    Some(procedure) => procedure,
                    None => {
                        if let Some(error) = stage_errors[input.output].take() {
                            return Err(error);
                        }
                        let interface = if input.output == 1 {
                            &frag_interface
                        } else {
                            &geometry.inputs.interface
                        };
                        self.stage(input.output, &input.source, interface, shaders)?
                    }
                };
                let bindings = operands.bindings(input.slot);
                let mut stage = shaders.capture_template(
                    &procedure.program,
                    device,
                    resources,
                    StageInvocationRequest {
                        bindings: &bindings,
                        launch: input.launch,
                        site: &procedure.site,
                        words: RootWords {
                            flags: alpha_flags,
                            alpha_reference,
                            first_mesh_group: input.first_mesh_group,
                            ..RootWords::default()
                        }
                        .with_pools(textures, samplers, device)?,
                        textures,
                        samplers,
                    },
                    recording_pool,
                )?;
                stage.admit_ordered_images_inline(device);
                stages[input.output] = Some(stage);
                if input.output == 1 && procedure.program.scene_origin_reader() {
                    origin = Some(Origin {
                        texture: bindings.texture(10)?,
                        camera: bindings.uniform(0)?,
                        directory: textures.cloned(),
                    });
                }
            }
            Ok(())
        })();
        let capture_error = match capture {
            Err(error) if stages.iter().all(Option::is_none) => return Err(error),
            result => result.err(),
        };
        Ok(Some(DrawInvocation {
            stages,
            capture_error,
            geometry,
            graphics: operands.owned_graphics(),
            origin,
            template: self.clone(),
        }))
    }
}

impl DrawInvocation {
    pub(in crate::graphics::guest_commands) fn can_inline_conditional(
        &self,
        stages: &[Option<Arc<StagePacket>>; 4],
        scene_enabled: bool,
    ) -> bool {
        if self.origin.is_some() {
            return false;
        }
        let att = &self.geometry.attachments;
        if att
            .colors
            .iter()
            .flatten()
            .any(|view| !view.surface().has_contents())
            || att
                .depth
                .as_ref()
                .is_some_and(|view| !view.surface().has_contents())
            || att
                .stencil
                .as_ref()
                .is_some_and(|view| !view.surface().has_contents())
        {
            return false;
        }
        for stage in stages.iter().flatten() {
            if stage.has_scene()
                || (scene_enabled && stage.scene_origin_reader())
                || stage.uses.iter().any(|u| u.write)
            {
                return false;
            }
        }
        true
    }
}

impl Cache {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::graphics::guest_commands) fn record_invocation(
        &self,
        invocation: DrawInvocation,
        stages: [Option<Arc<StagePacket>>; 4],
        modes: DeviceModes,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        samples: Option<&nvn::Samples>,
        rates: &mut rate::Rates,
    ) -> Result<Option<SceneDraw>, BootFault> {
        let origin = invocation.origin.as_ref().map(|origin| OriginOperands {
            texture: origin.texture,
            camera: origin.camera,
            directory: origin.directory.as_ref(),
        });
        self.record_ready(
            invocation.geometry,
            stages,
            &invocation.graphics,
            origin,
            &invocation.template,
            modes,
            resources,
            device,
            recording,
            requirements,
            scene_enabled,
            samples,
            rates,
        )
    }
}
