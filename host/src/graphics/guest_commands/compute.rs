//! The compute launch consumes one installed packet and pipeline. Dispatch
//! group dimensions stay device-side for indirect commands.
use super::{BootFault, Call, bindings::Registers, fault, requirements::Requirements};
use crate::graphics::native_backend::Preparation as Device;
use crate::graphics::{
    guest_memory::ReadResources as Resources,
    guest_shaders::{self, Launch, RootWords, StagePacket, StageRequest},
    native_scene::{Dispatch as SceneDispatch, Marker},
};
use nvn::Recording;
use std::sync::Arc;
mod template;
pub(super) use template::Template;

#[derive(Clone, Copy)]
pub(super) enum Dispatch {
    Direct([u32; 3]),
    Indirect(u64),
}

impl Dispatch {
    pub fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
        let x = call.cpu.x;
        Ok(Some(match name {
            "nvnCommandBufferDispatchCompute" => {
                let mut groups = [0; 3];
                for (out, word) in groups.iter_mut().zip(&x[1..4]) {
                    *out = u32::try_from(*word as i32)
                        .map_err(|_| fault("negative NVN dispatch size"))?;
                }
                Self::Direct(groups)
            }
            "nvnCommandBufferDispatchComputeIndirect" => Self::Indirect(x[1]),
            _ => return Ok(None),
        }))
    }

    pub fn encode(
        self,
        inputs: &Registers,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        records: &nvn::RecordingPool,
    ) -> Result<Option<Arc<Marker>>, BootFault> {
        let stage = &inputs.stages[5];
        let source = stage.source.as_ref().ok_or_else(|| {
            fault("NVN dispatch has no compute program in its resolved queue state")
        })?;
        let launch = self.launch();
        let prepared = shaders.prepare_packet(
            device,
            resources,
            StageRequest {
                source,
                bindings: &stage.bindings,
                launch,
                graphics: None,
                textures: inputs.patch.texture_pool.as_ref(),
                samplers: inputs.patch.sampler_pool.as_ref(),
                words: RootWords::default(),
            },
            records,
        )?;
        self.record_prepared(
            prepared,
            shaders,
            device,
            recording,
            requirements,
            scene_enabled,
        )
    }

    fn launch(self) -> Launch {
        match self {
            Self::Direct(groups) => Launch::Compute(groups),
            Self::Indirect(_) => Launch::ComputeIndirect,
        }
    }

    fn record_prepared(
        self,
        prepared: Arc<StagePacket>,
        shaders: &mut guest_shaders::State,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
    ) -> Result<Option<Arc<Marker>>, BootFault> {
        requirements.bind(prepared.descriptor_witnesses())?;
        requirements.holes(&prepared.holes);
        requirements.pointers(&prepared.pointers);
        let pipeline = shaders.compute_pipeline(device, &prepared)?;
        let packet = prepared.single_stage();
        let indirect = match self {
            Self::Indirect(address) => Some(device.binding(address, 12).map_err(fault)?),
            _ => None,
        };
        device
            .record(recording, |recorder| match self {
                Self::Direct(groups) => recorder.dispatch(&pipeline, &packet, groups),
                Self::Indirect(_) => {
                    let arguments = indirect.as_ref().expect("qualified indirect buffer");
                    if let Some(driver) = &prepared.indirect_driver {
                        recorder.copy_physical(arguments, driver, 12)?;
                    }
                    recorder.dispatch_indirect(&pipeline, &packet, arguments)
                }
            })
            .map_err(fault)?;
        if !scene_enabled {
            return Ok(None);
        }
        Ok(prepared.scene_stage().map(|stage| {
            Arc::new(Marker::Compute {
                stage,
                packet: prepared,
                pipeline,
                dispatch: match indirect {
                    Some(arguments) => SceneDispatch::Indirect(arguments),
                    None => match self {
                        Self::Direct(groups) => SceneDispatch::Direct(groups),
                        Self::Indirect(_) => unreachable!("qualified indirect buffer"),
                    },
                },
            })
        }))
    }
}
