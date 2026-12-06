//! Recorder-owned draw procedure, separate from each admitted invocation.
mod stages;
use super::*;
use crate::graphics::{
    guest_commands::list::{LaunchOperands, OwnedGraphicsProjection, Realization},
    guest_memory::DescriptorPool,
    guest_shaders::{
        BindingRead, StageInvocation, StageInvocationRequest, StageProcedure, StageProcedures,
    },
};
use shader::native::Source;
pub(in crate::graphics::guest_commands) use stages::DrawSources;
use std::sync::Mutex;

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
                            },
                            textures: operands.textures(),
                            samplers: operands.samplers(),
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

    pub(in crate::graphics::guest_commands) fn capture_invocation_inline(
        &self,
        sources: DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        device: &mut Device,
        resources: &Resources,
        render: &Cache,
        shaders: &guest_shaders::State,
        recording_pool: &nvn::RecordingPool,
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
        let topology = next
            .topology
            .unwrap_or(vk::PrimitiveTopology::TRIANGLE_LIST);
        let targets = graphics
            .targets()
            .ok_or_else(|| fault("NVN draw has no attachments in its resolved queue state"))?;
        let attachments = Attachments::get(device, targets)?;
        let area = attachments.area(graphics, device.caps())?;
        let extent = [area.extent.width, area.extent.height];
        let key = Cache::vertex_key(mesh, graphics);
        let mut mesh_words = None;
        let (args, index) = arguments::physical_args(device, next.command, &mut mesh_words)?;
        let raw_inputs = stages::inputs(sources, shaders);
        let alpha_flags = (graphics.color().unwrap_or(COLOR) >> 12) & 15;
        let alpha_test = !matches!(alpha_flags, 0 | 8);
        let frag_interface = render.fragment_interface(&attachments, alpha_test);
        let mut lent: [Option<Arc<StageProcedure>>; 4] = Default::default();
        // Single lock on `self.state` for the warm path: match or populate
        // `inputs` from the thread-local vertex layout cache and lend all
        // stage procedures together.
        let inputs = {
            let mut state = self.state.lock().unwrap();
            let hit = if let Some(existing) = state.inputs.as_ref().filter(|i| i.key == key) {
                Some(existing.clone())
            } else if let Some(tls_hit) = geometry::thread_vertex_layout(&key) {
                state.inputs = Some(tls_hit.clone());
                Some(tls_hit)
            } else {
                None
            };
            if let Some(inputs) = hit {
                for item in raw_inputs.iter().flatten() {
                    let Ok(input) = item else {
                        break;
                    };
                    let interface = if input.output == 1 {
                        frag_interface
                    } else {
                        &inputs.interface
                    };
                    lent[input.output] =
                        state.stages[input.output].lend(&input.source, Some(interface));
                }
                inputs
            } else {
                drop(state);
                let resolved = render.resolve_vertex_layout(key, device)?;
                let mut state = self.state.lock().unwrap();
                state.inputs = Some(resolved.clone());
                for item in raw_inputs.iter().flatten() {
                    let Ok(input) = item else {
                        break;
                    };
                    let interface = if input.output == 1 {
                        frag_interface
                    } else {
                        &resolved.interface
                    };
                    lent[input.output] =
                        state.stages[input.output].lend(&input.source, Some(interface));
                }
                resolved
            }
        };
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
        let mut stages: [Option<StageInvocation>; 4] = Default::default();
        let mut origin = None;
        let capture: Result<(), BootFault> = (|| {
            for input in raw_inputs.into_iter().flatten() {
                let input = input?;
                let procedure = match lent[input.output].take() {
                    Some(procedure) => procedure,
                    None => {
                        let interface = if input.output == 1 {
                            render.fragment_interface(&geometry.attachments, alpha_test)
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
                            alpha_reference: graphics.alpha_ref().unwrap_or_default().to_bits(),
                            first_mesh_group: input.first_mesh_group,
                        },
                        textures: operands.textures(),
                        samplers: operands.samplers(),
                    },
                    recording_pool,
                )?;
                stage.admit_ordered_images_inline(device);
                stages[input.output] = Some(stage);
                if input.output == 1 && procedure.program.scene_origin_reader() {
                    origin = Some(Origin {
                        texture: bindings.texture(10)?,
                        camera: bindings.uniform(0)?,
                        directory: operands.textures().cloned(),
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
