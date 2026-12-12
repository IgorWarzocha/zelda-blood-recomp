//! Native scene markers recorded directly onto the active `DirectRecorder`.
use super::{BootFault, Capture, Dispatch, Effects, State, fault};
use crate::graphics::{guest_memory::Resources, guest_shaders::StagePacket};
use crate::map::SharedSpace;
use nvn::{
    Device, Draw, Pipeline, ShaderPacket, Submission,
    direct::DirectRecorder,
    scene::{CAMERA_BYTES, SceneOrigin},
};
use shader::native::ScenePostprocessStage as Stage;
use std::sync::Arc;

pub(crate) enum Marker {
    Origin(SceneOrigin),
    Composite {
        draw: Box<Draw>,
        shaders: ShaderPacket,
        fragment: Arc<StagePacket>,
        pipeline: Pipeline,
        effects: Effects,
    },
    Compute {
        stage: Stage,
        packet: Arc<StagePacket>,
        shaders: ShaderPacket,
        pipeline: Pipeline,
        dispatch: Dispatch,
    },
}

pub(crate) enum PreparedMarker {
    Unrelated,
    SlotBusy(Submission),
    CameraPending(Submission),
    Origin(nvn::scene::SceneFrame),
    Composite {
        companion: super::Composite,
        pipeline: Pipeline,
    },
    Compute {
        stage: Stage,
        companion: super::postprocess::Compute,
        fork: ShaderPacket,
        pipeline: Pipeline,
    },
}

impl Marker {
    pub(crate) fn prepare(
        &self,
        scene: &mut State,
        device: &mut Device,
        resources: &Resources,
        space: &SharedSpace,
    ) -> Result<PreparedMarker, BootFault> {
        match self {
            Self::Origin(origin) => {
                let cpu_camera = try_read_cpu_camera(origin, resources, space)?;
                match scene.begin_origin(origin, cpu_camera.as_ref())? {
                    Capture::Unrelated => Ok(PreparedMarker::Unrelated),
                    Capture::SlotBusy(receipt) => Ok(PreparedMarker::SlotBusy(receipt)),
                    Capture::Ready(frame) => Ok(PreparedMarker::Origin(frame)),
                }
            }
            Self::Composite {
                draw,
                shaders,
                fragment,
                pipeline,
                effects,
            } => {
                if let Some(branch) = &scene.branch
                    && let Some(receipt) = branch.frame.camera_pending().map_err(fault)?
                {
                    return Ok(PreparedMarker::CameraPending(receipt));
                }
                let Some(companion) = scene.compose(device, draw, shaders, fragment, *effects)?
                else {
                    return Ok(PreparedMarker::Unrelated);
                };
                Ok(PreparedMarker::Composite {
                    companion,
                    pipeline: pipeline.clone(),
                })
            }
            Self::Compute {
                stage,
                packet,
                shaders,
                pipeline,
                dispatch,
            } => {
                let Some(companion) =
                    scene.compute(device, *stage, packet, dispatch.clone(), |image| {
                        resources.scene_image_key(image.surface())
                    })?
                else {
                    return Ok(PreparedMarker::Unrelated);
                };
                let fork =
                    companion.prepare_fork(device, packet, shaders, scene.direct_pool_mut()?)?;
                Ok(PreparedMarker::Compute {
                    stage: *stage,
                    companion,
                    fork,
                    pipeline: pipeline.clone(),
                })
            }
        }
    }
}

impl PreparedMarker {
    /// Encode the prepared scene capture or companion dispatch onto `recorder`
    /// and advance scene lineage state. Returns `true` when this marker published
    /// a new HDR/SDR canvas requiring a submission flush for `scene.accepted`.
    pub(crate) fn encode(
        self,
        scene: &mut State,
        recorder: &mut DirectRecorder<'_>,
        resources: &Resources,
    ) -> Result<bool, BootFault> {
        match self {
            Self::Unrelated | Self::SlotBusy(_) | Self::CameraPending(_) => Ok(false),
            Self::Origin(frame) => {
                recorder.capture_scene(&frame).map_err(fault)?;
                Ok(false)
            }
            Self::Composite {
                companion,
                pipeline,
            } => {
                let publishes_canvas = companion.in_place;
                companion.encode(recorder, &pipeline)?;
                scene.composed(companion, |original| {
                    resources
                        .scene_image_key(original)?
                        .ok_or_else(|| fault("FSR original composite has no exact backing"))
                })?;
                Ok(publishes_canvas)
            }
            Self::Compute {
                stage,
                companion,
                fork,
                pipeline,
            } => {
                companion.encode(recorder, &fork, &pipeline)?;
                let publishes_canvas = companion.canvas.is_some();
                scene.computed(stage, companion.canvas)?;
                Ok(publishes_canvas)
            }
        }
    }
}

fn try_read_cpu_camera(
    origin: &SceneOrigin,
    resources: &Resources,
    space: &SharedSpace,
) -> Result<Option<[u8; CAMERA_BYTES as usize]>, BootFault> {
    let Some(loc) = origin.camera_cpu_location() else {
        return Ok(None);
    };
    let Some(pool_end) = loc.pool_offset.checked_add(CAMERA_BYTES) else {
        return Ok(None);
    };
    if resources
        .aliases()
        .has_dirty_images_in_range(loc.pool_serial, loc.pool_offset..pool_end)
    {
        return Ok(None);
    }
    let mem = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?;
    let va = memory::GuestAddr::new(loc.cpu_address);
    if !mem.readable(va, CAMERA_BYTES) {
        return Ok(None);
    }
    let mut raw = [0u8; CAMERA_BYTES as usize];
    if mem.read(va, &mut raw).is_err() {
        return Ok(None);
    }
    Ok(Some(raw))
}
