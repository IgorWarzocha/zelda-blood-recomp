//! One recorder-owned compute procedure, qualified by its immutable source.
use super::*;
use crate::graphics::guest_commands::list::LaunchOperands;
use crate::graphics::guest_shaders::{StageInvocationRequest, StageSite, StageTemplate};
use shader::native::Source;
use std::sync::Mutex;

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Template {
    procedure: Mutex<Option<Procedure>>,
}

struct Procedure {
    source: Arc<Source>,
    program: Arc<StageTemplate>,
    site: StageSite,
}

impl Template {
    fn program(
        &self,
        source: &Arc<Source>,
        shaders: &mut guest_shaders::State,
    ) -> Result<(Arc<StageTemplate>, StageSite, bool), BootFault> {
        {
            let retained = self.procedure.lock().unwrap();
            if let Some(procedure) = &*retained
                && Arc::ptr_eq(&procedure.source, source)
            {
                return Ok((procedure.program.clone(), procedure.site.clone(), true));
            }
        }
        let program = shaders.stage_template(source.clone(), None)?;
        let site = StageSite::default();
        *self.procedure.lock().unwrap() = Some(Procedure {
            source: source.clone(),
            program: program.clone(),
            site: site.clone(),
        });
        Ok((program, site, false))
    }

    pub(in crate::graphics::guest_commands) fn encode(
        &self,
        dispatch: Dispatch,
        operands: &LaunchOperands<'_>,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        records: &nvn::RecordingPool,
    ) -> Result<Option<Arc<Marker>>, BootFault> {
        let source = operands.source(5).ok_or_else(|| {
            fault("NVN dispatch has no compute program in its resolved queue state")
        })?;
        let (program, site, retained) = self.program(source, shaders)?;
        let bindings = operands.bindings(5);
        let invocation = shaders.capture_template(
            &program,
            device,
            resources,
            StageInvocationRequest {
                bindings: &bindings,
                launch: dispatch.launch(),
                site: &site,
                words: RootWords::default(),
                textures: operands.textures(),
                samplers: operands.samplers(),
            },
            records,
        )?;
        let prepared = shaders.materialize_invocation(device, resources, invocation, records)?;
        let marker = dispatch.record_prepared(
            prepared,
            shaders,
            device,
            recording,
            requirements,
            scene_enabled,
        )?;
        platform::frame_trace::event(
            "nvn_projected_launch",
            format_args!("kind=compute retained_program={retained}"),
        );
        Ok(marker)
    }
}
