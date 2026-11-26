//! Recorder-owned draw procedure, separate from each admitted invocation.
mod stages;
use super::*;
use crate::graphics::{
    guest_commands::list::{LaunchOperands, Native, OwnedGraphicsProjection, Realization, Realize},
    guest_memory::DescriptorPool,
    guest_shaders::{
        BindingRead, StageInvocation, StageInvocationRequest, StageProcedure, StageProcedures,
    },
};
use shader::native::Source;
use std::sync::Mutex;

pub(in crate::graphics::guest_commands) struct DrawTemplate {
    pub(super) native: nvn::LaunchPlan,
    pub(super) state: Mutex<State>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) pipeline: pipelines::Retained,
    inputs: Option<Arc<InputLayout>>,
    stages: [StageProcedures; 4],
}

impl Default for DrawTemplate {
    fn default() -> Self {
        Self {
            native: nvn::LaunchPlan::new(),
            state: Mutex::default(),
        }
    }
}

impl DrawTemplate {
    pub(in crate::graphics::guest_commands) fn knows_fragment(&self, source: &Arc<Source>) -> bool {
        self.state
            .try_lock()
            .map_or(true, |state| state.stages[1].knows_source(source))
    }

    pub(in crate::graphics::guest_commands) fn fragment_launch(next: Draw) -> Launch {
        stages::fragment_launch(next)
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
        let Ok(formats) = Attachments::shader_formats(targets) else {
            return;
        };
        let mut interface = GraphicsInterface::default();
        interface.color_formats(formats);
        let Ok(procedure) = self.stage(1, source, &Arc::new(interface), owner.shaders) else {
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
        receipt: std::sync::Weak<std::sync::atomic::AtomicBool>,
    ) {
        let sites: Vec<_> = self
            .state
            .lock()
            .unwrap()
            .stages
            .iter()
            .flat_map(StageProcedures::sites)
            .collect();
        for site in sites {
            site.nominate(generation, receipt.clone());
        }
    }

    fn stage(
        &self,
        output: usize,
        source: &Arc<Source>,
        interface: &Arc<GraphicsInterface>,
        shaders: &mut guest_shaders::State,
    ) -> Result<Arc<StageProcedure>, BootFault> {
        if let Some(owner) = self.state.lock().unwrap().stages[output].lend(source, Some(interface))
        {
            return Ok(owner);
        }
        // The original procedure slot owns qualified source/IO variants; fresh
        // capture still supplies every bank, descriptor and pointer receipt.
        let program = shaders.stage_template(source.clone(), Some(interface.clone()))?;
        let (owner, retired) = self.state.lock().unwrap().stages[output].install(program);
        drop(retired);

        Ok(owner)
    }
}

pub(in crate::graphics::guest_commands) struct DrawInvocation {
    pub(in crate::graphics::guest_commands) packets: guest_shaders::StagePackets,
    geometry: Geometry,
    graphics: OwnedGraphicsProjection,
    sources: [Option<Arc<Source>>; 2],
    origin: Option<Origin>,
    template: Arc<DrawTemplate>,
}

struct Origin {
    texture: u64,
    camera: guest_shaders::Range,
    directory: Option<DescriptorPool>,
}

impl DrawTemplate {
    pub(in crate::graphics::guest_commands) async fn capture_invocation(
        self: &Arc<Self>,
        next: Draw,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
    ) -> Result<Option<DrawInvocation>, BootFault> {
        let graphics = operands.graphics();
        if next.empty() || graphics.render_enable() == Some(false) {
            return Ok(None);
        }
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
        self.state.lock().unwrap().inputs = Some(geometry.inputs.clone());
        let mut stages: [Option<StageInvocation>; 4] = Default::default();
        let mut origin = None;
        let capture: Result<(), BootFault> = async {
            for input in runtime
                .run(|owner| stages::inputs(next, operands, owner.shaders))
                .into_iter()
                .flatten()
            {
                let input = input?;
                let procedure = runtime.run(|owner| {
                    self.stage(
                        input.output,
                        &input.source,
                        &geometry.inputs.interface,
                        owner.shaders,
                    )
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
                                flags: (graphics.color().unwrap_or(COLOR) >> 12) & 15,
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
        let packets = runtime.run(|owner| {
            owner.shaders.stream_invocations(
                owner.device,
                stages,
                owner.recording_pool,
                capture_error,
            )
        });
        Ok(Some(DrawInvocation {
            packets,
            geometry,
            graphics: operands.owned_graphics(),
            sources: [if mesh { 7 } else { 0 }, 1].map(|slot| operands.source(slot).cloned()),
            origin,
            template: self.clone(),
        }))
    }
}

impl DrawInvocation {
    pub(in crate::graphics::guest_commands) fn record(
        self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<Recording>,
    ) -> Result<(), BootFault> {
        let stages = self.packets.results(owner.shaders, owner.device)?;
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        let origin = self.origin.as_ref().map(|origin| OriginOperands {
            texture: origin.texture,
            camera: origin.camera,
            directory: origin.directory.as_ref(),
        });
        let scene = owner.render.record_ready(
            self.geometry,
            stages,
            &self.graphics,
            self.sources.each_ref().map(Option::as_ref),
            origin,
            &self.template,
            owner.modes,
            owner.resources,
            owner.device,
            recording,
            &mut native.requirements,
            owner.scene_enabled,
            owner.samples,
        )?;
        native.after_draw(scene, owner, pending)
    }
}
