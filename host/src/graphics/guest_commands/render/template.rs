//! Recorder-owned draw procedure, separate from each admitted invocation.
mod stages;
use super::*;
use crate::graphics::{
    guest_commands::list::{LaunchOperands, OwnedGraphicsProjection},
    guest_memory::DescriptorPool,
    guest_shaders::{
        BindingRead, StageInvocation, StageInvocationRequest, StageSite, StageTemplate,
    },
};
use shader::native::Source;
use std::sync::Mutex;

#[derive(Clone)]
pub(in crate::graphics::guest_commands) struct DrawTemplate {
    pub(super) native: nvn::LaunchPlan,
    pub(super) state: Arc<Mutex<State>>,
}

#[derive(Default)]
pub(super) struct State {
    structure: Option<Arc<Structure>>,
    pub(super) pipeline: pipelines::Retained,
    inputs: Option<Arc<InputLayout>>,
    stages: [Option<Arc<StageOwner>>; 4],
}

struct StageOwner {
    source: Arc<Source>,
    interface: Arc<GraphicsInterface>,
    program: Arc<StageTemplate>,
    site: StageSite,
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
    pub(super) fn assembly(
        &self,
        stages: pipelines::StageSet<Arc<StagePacket>>,
        caps: &nvn::GpuCaps,
    ) -> Arc<Assembly> {
        let retained = self.state.lock().unwrap().structure.clone();
        let assembly = Arc::new(Assembly::new(stages, caps, retained));
        self.state.lock().unwrap().structure = Some(assembly.structure.clone());
        assembly
    }

    fn stage(
        &self,
        output: usize,
        source: &Arc<Source>,
        interface: &Arc<GraphicsInterface>,
        shaders: &mut guest_shaders::State,
    ) -> Result<Arc<StageOwner>, BootFault> {
        {
            let state = self.state.lock().unwrap();
            if let Some(owner) = &state.stages[output]
                && Arc::ptr_eq(&owner.source, source)
                && Arc::ptr_eq(&owner.interface, interface)
            {
                return Ok(owner.clone());
            }
        }
        // No capture or byte-derived authority is held in the procedure slot.
        // A different executable declaration installs a new immutable program.
        let program = shaders.stage_template(source.clone(), Some(interface.clone()))?;
        let owner = Arc::new(StageOwner {
            source: source.clone(),
            interface: interface.clone(),
            program,
            site: StageSite::default(),
        });
        self.state.lock().unwrap().stages[output] = Some(owner.clone());
        Ok(owner)
    }
}

pub(in crate::graphics::guest_commands) struct DrawInvocation {
    pub(in crate::graphics::guest_commands) stages: [Option<StageInvocation>; 4],
    geometry: Geometry,
    graphics: OwnedGraphicsProjection,
    sources: [Option<Arc<Source>>; 2],
    origin: Option<Origin>,
    template: DrawTemplate,
}

struct Origin {
    texture: u64,
    camera: guest_shaders::Range,
    directory: Option<DescriptorPool>,
}

impl Cache {
    pub(in crate::graphics::guest_commands) fn capture_template(
        &mut self,
        template: &DrawTemplate,
        next: Draw,
        operands: &LaunchOperands<'_>,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        records: &nvn::RecordingPool,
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
        let retained = template.state.lock().unwrap().inputs.clone();
        let geometry = self.geometry(next, graphics, device, retained.as_ref())?;
        template.state.lock().unwrap().inputs = Some(geometry.inputs.clone());
        let mut stages: [Option<StageInvocation>; 4] = Default::default();
        let mut origin = None;
        for input in stages::inputs(next, operands, shaders)
            .into_iter()
            .flatten()
        {
            let input = input?;
            let procedure = template.stage(
                input.output,
                &input.source,
                &geometry.inputs.interface,
                shaders,
            )?;
            let bindings = operands.bindings(input.slot);
            stages[input.output] = Some(shaders.capture_template(
                &procedure.program,
                device,
                resources,
                StageInvocationRequest {
                    bindings: &bindings,
                    launch: input.launch,
                    indexed:
                        matches!(next.command, Command::Indexed { .. }).then_some(&procedure.site),
                    words: RootWords {
                        flags: (graphics.color().unwrap_or(COLOR) >> 12) & 15,
                        alpha_reference: graphics.alpha_ref().unwrap_or_default().to_bits(),
                        first_mesh_group: input.first_mesh_group,
                    },
                    textures: operands.textures(),
                    samplers: operands.samplers(),
                },
                records,
            )?);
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
        Ok(Some(DrawInvocation {
            stages,
            geometry,
            graphics: operands.owned_graphics(),
            sources: [if mesh { 7 } else { 0 }, 1].map(|slot| operands.source(slot).cloned()),
            origin,
            template: template.clone(),
        }))
    }

    pub(in crate::graphics::guest_commands) fn record_invocation(
        &mut self,
        invocation: DrawInvocation,
        stages: [Option<Arc<StagePacket>>; 4],
        modes: DeviceModes,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        samples: Option<&nvn::Samples>,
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
            invocation.sources.each_ref().map(Option::as_ref),
            origin,
            Some(&invocation.template),
            modes,
            resources,
            device,
            recording,
            requirements,
            scene_enabled,
            samples,
        )
    }
}
