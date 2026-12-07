//! One recorder-owned compute procedure, qualified by its immutable source.
use super::*;
use crate::graphics::guest_commands::list::{LaunchOperands, Realization};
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
}

impl Template {
    pub(in crate::graphics::guest_commands) fn nominate_inputs(
        &self,
        generation: u64,
        receipt: std::sync::Weak<nvn::DormantReceipt>,
    ) {
        let mut sites = Vec::new();
        self.procedure.lock().unwrap().extend_sites(&mut sites);
        for site in sites {
            site.nominate(generation, receipt.clone());
        }
    }

    fn program(
        &self,
        source: &Arc<Source>,
        shaders: &guest_shaders::State,
    ) -> Result<(Arc<StageTemplate>, StageSite, bool), BootFault> {
        if let Some(procedure) = self.procedure.lock().unwrap().lend(source, None) {
            return Ok((procedure.program.clone(), procedure.site.clone(), true));
        }
        let program = shaders.stage_template(source.clone(), None)?;
        let (procedure, retired) = self.procedure.lock().unwrap().install(program, shaders);
        drop(retired);
        Ok((procedure.program.clone(), procedure.site.clone(), false))
    }

    pub(in crate::graphics::guest_commands) async fn capture(
        &self,
        dispatch: Dispatch,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
    ) -> Result<CapturedDispatch, BootFault> {
        let source = operands.source(5).ok_or_else(|| {
            fault("NVN dispatch has no compute program in its resolved queue state")
        })?;
        let (program, site, retained) = runtime.run(|owner| self.program(source, owner.shaders))?;
        let bindings = operands.bindings(5);
        let mut invocation = runtime.run(|owner| {
            owner.shaders.capture_template(
                &program,
                owner.device,
                owner.resources,
                StageInvocationRequest {
                    bindings: &bindings,
                    launch: dispatch.launch(),
                    site: &site,
                    words: RootWords::default().with_pools(
                        operands.textures(),
                        operands.samplers(),
                        owner.device,
                    )?,
                    textures: operands.textures(),
                    samplers: operands.samplers(),
                },
                owner.recording_pool,
            )
        })?;
        invocation
            .admit_ordered_images(runtime.device, runtime.queue, runtime.reservation)
            .await;
        let packets = runtime.run(|owner| {
            owner.shaders.stream_invocations(
                owner.device,
                [Some(invocation), None, None, None],
                owner.recording_pool,
                None,
            )
        });
        platform::frame_trace::event(
            "nvn_projected_launch",
            format_args!("kind=compute retained_program={retained}"),
        );
        Ok(CapturedDispatch {
            dispatch,
            packets,
            plan: self.native.clone(),
        })
    }

    pub(in crate::graphics::guest_commands) fn capture_inline(
        &self,
        dispatch: Dispatch,
        operands: &LaunchOperands<'_>,
        device: &mut Device,
        resources: &crate::graphics::guest_memory::ReadResources,
        shaders: &guest_shaders::State,
        recording_pool: &nvn::RecordingPool,
    ) -> Result<(guest_shaders::StageInvocation, nvn::LaunchPlan), BootFault> {
        let source = operands.source(5).ok_or_else(|| {
            fault("NVN dispatch has no compute program in its resolved queue state")
        })?;
        let (program, site, retained) = self.program(source, shaders)?;
        let bindings = operands.bindings(5);
        let mut invocation = shaders.capture_template(
            &program,
            device,
            resources,
            StageInvocationRequest {
                bindings: &bindings,
                launch: dispatch.launch(),
                site: &site,
                words: RootWords::default().with_pools(
                    operands.textures(),
                    operands.samplers(),
                    device,
                )?,
                textures: operands.textures(),
                samplers: operands.samplers(),
            },
            recording_pool,
        )?;
        invocation.admit_ordered_images_inline(device);
        platform::frame_trace::event(
            "nvn_projected_launch",
            format_args!("kind=compute retained_program={retained}"),
        );
        Ok((invocation, self.native.clone()))
    }
}
