//! The compute launch consumes one installed packet and pipeline. Dispatch
//! group dimensions stay device-side for indirect commands.
use super::{BootFault, Call, fault, requirements::Requirements};
use crate::graphics::native_backend::Preparation as Device;
use crate::graphics::{
    guest_shaders::{self, Launch, RootWords, StagePacket},
    native_scene::{Dispatch as SceneDispatch, Marker},
};
use nvn::Recording;
use std::sync::Arc;
mod template;
pub(super) use template::{CapturedDispatch, Template};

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

    fn launch(self) -> Launch {
        match self {
            Self::Direct(groups) => Launch::Compute(groups),
            Self::Indirect(_) => Launch::ComputeIndirect,
        }
    }

    pub(super) fn record_prepared(
        self,
        plan: &nvn::LaunchPlan,
        prepared: Arc<StagePacket>,
        shaders: &mut guest_shaders::State,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        probe: Option<&super::argument_probe::Compute>,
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
        let heads = probe.map(|probe| probe.heads(device)).unwrap_or_default();
        let subgroup = if prepared.subgroup32 {
            32
        } else {
            device.caps().subgroup_size
        };
        device
            .record(recording, |recorder| {
                match self {
                    Self::Direct(groups) => {
                        recorder.dispatch_planned(plan, &pipeline, &packet, groups)?
                    }
                    Self::Indirect(_) => {
                        let arguments = indirect.as_ref().expect("qualified indirect buffer");
                        if let Some(driver) = &prepared.indirect_driver {
                            let words = prepared.driver_copy_words;
                            // One contiguous transfer for the needed words;
                            // keep X..Z together rather than add a second copy
                            // command for the uncommon disjoint X/Z mask.
                            if matches!(words, 0 | 0b111 | 0b101) {
                                recorder.copy_physical(arguments, driver, 12)?;
                            } else {
                                let first = words.trailing_zeros();
                                let last = u8::BITS - words.leading_zeros();
                                let offset = u64::from(first) * 4;
                                let bytes = u64::from(last - first) * 4;
                                let source = arguments.slice(offset, bytes)?;
                                let target = driver.slice(offset, bytes)?;
                                recorder.copy_physical(&source, &target, bytes)?;
                            }
                        }
                        if let Some(driver) = &prepared.snapshot_driver {
                            recorder.copy_physical(arguments, driver, 12)?;
                        }
                        if let Some(probe) = probe.filter(|_| nvn::argument_probe_active()) {
                            recorder.probe_arguments(
                                probe.label(
                                    "dispatch-indirect",
                                    self,
                                    &prepared.artifact.fingerprint,
                                ),
                                arguments,
                                None,
                                false,
                            )?;
                        }
                        let capture = probe.and_then(|probe| {
                            probe.start_snapshot(
                                recorder,
                                &prepared,
                                &packet,
                                arguments,
                                prepared
                                    .snapshot_driver
                                    .as_ref()
                                    .or(prepared.indirect_driver.as_ref()),
                                subgroup,
                                pipeline.identity(),
                            )
                        });
                        recorder.dispatch_indirect_planned(plan, &pipeline, &packet, arguments)?;
                        if let Some(capture) = capture {
                            capture.finish(recorder);
                        }
                    }
                }
                if let Some(probe) = probe {
                    for (slot, guest, header) in &heads {
                        let label = probe.label(
                            "post-dispatch-ssbo-head",
                            self,
                            &prepared.artifact.fingerprint,
                        );
                        recorder.probe_arguments(
                            format!("{label} slot={slot} guest_address={guest:x}"),
                            header,
                            None,
                            false,
                        )?;
                    }
                }
                Ok(())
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
