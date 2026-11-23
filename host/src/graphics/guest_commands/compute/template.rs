//! One recorder-owned compute procedure, qualified by its immutable source.
use super::*;
use crate::graphics::guest_commands::list::LaunchOperands;
use crate::graphics::guest_shaders::{
    StageInvocationRequest, StagePackets, StageProcedures, StageSite, StageTemplate,
};
use shader::native::Source;
use std::sync::Mutex;

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Template {
    procedure: Mutex<StageProcedures>,
    native: nvn::LaunchPlan,
}

pub(in crate::graphics::guest_commands) struct CapturedDispatch {
    pub dispatch: Dispatch,
    pub packets: StagePackets,
    pub plan: nvn::LaunchPlan,
    pub argument_probe: Option<super::super::argument_probe::Compute>,
}

impl Template {
    pub(in crate::graphics::guest_commands) fn nominate_inputs(
        &self,
        generation: u64,
        receipt: std::sync::Weak<std::sync::atomic::AtomicBool>,
    ) {
        let sites: Vec<_> = self.procedure.lock().unwrap().sites().collect();
        for site in sites {
            site.nominate(generation, receipt.clone());
        }
    }

    fn program(
        &self,
        source: &Arc<Source>,
        shaders: &mut guest_shaders::State,
    ) -> Result<(Arc<StageTemplate>, StageSite, bool), BootFault> {
        if let Some(procedure) = self.procedure.lock().unwrap().lend(source, None) {
            return Ok((procedure.program.clone(), procedure.site.clone(), true));
        }
        let program = shaders.stage_template(source.clone(), None)?;
        let (procedure, retired) = self.procedure.lock().unwrap().install(program);
        drop(retired);
        Ok((procedure.program.clone(), procedure.site.clone(), false))
    }

    pub(in crate::graphics::guest_commands) fn capture(
        &self,
        dispatch: Dispatch,
        operands: &LaunchOperands<'_>,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        records: &nvn::RecordingPool,
    ) -> Result<CapturedDispatch, BootFault> {
        let source = operands.source(5).ok_or_else(|| {
            fault("NVN dispatch has no compute program in its resolved queue state")
        })?;
        let (program, site, retained) = self.program(source, shaders)?;
        let bindings = operands.bindings(5);
        let argument_probe = super::super::argument_probe::compute(source.identity(), &bindings);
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
        let packets =
            shaders.stream_invocations(device, resources, vec![invocation], records, None);
        platform::frame_trace::event(
            "nvn_projected_launch",
            format_args!("kind=compute retained_program={retained}"),
        );
        Ok(CapturedDispatch {
            dispatch,
            packets,
            plan: self.native.clone(),
            argument_probe,
        })
    }
}
