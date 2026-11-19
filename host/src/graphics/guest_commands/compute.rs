//! The compute launch consumes one installed packet and pipeline. Dispatch
//! group dimensions stay device-side for indirect commands.
use super::{BootFault, Call, bindings::Registers, fault, requirements::Requirements};
use crate::graphics::{
    guest_memory::Resources,
    guest_shaders::{self, Launch, RootWords, StageRequest},
};
use nvn::{Device, Recording};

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
    ) -> Result<(), BootFault> {
        let stage = &inputs.stages[5];
        let source = stage
            .source
            .as_ref()
            .ok_or_else(|| fault("NVN dispatch has no local compute program binding"))?;
        let launch = match self {
            Self::Direct(groups) => Launch::Compute(groups),
            Self::Indirect(_) => Launch::ComputeIndirect,
        };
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
        )?;
        requirements.bind(prepared.descriptor_witnesses())?;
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
            .map_err(fault)
    }
}
