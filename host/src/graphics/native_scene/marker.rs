//! Native list variants retain markers, not temporal command buffers.
//! Ordinary cached chunks continue to submit unchanged across frame epochs.
use super::{BootFault, Capture, Dispatch, Effects, State, fault};
use crate::graphics::{guest_memory::Resources, guest_shaders::StagePacket};
use crate::map::SharedSpace;
use nvn::{
    Device, Draw, Pipeline, Program, ShaderPacket, Submission,
    scene::{CAMERA_BYTES, SceneOrigin},
};
use shader::native::ScenePostprocessStage as Stage;
use std::sync::Arc;

pub(crate) enum Marker {
    /// Insert immediately before the original reader, after the real depth and
    /// camera writes. This typed origin is retained when the variant seals.
    Origin(SceneOrigin),
    /// Immediately after the unchanged original draw and before later effects.
    Composite {
        draw: Box<Draw>,
        shaders: ShaderPacket,
        fragment: Arc<StagePacket>,
        pipeline: Pipeline,
        effects: Effects,
    },
    /// Immediately after the actual original dispatch and before its next consumer.
    Compute {
        stage: Stage,
        packet: Arc<StagePacket>,
        pipeline: Pipeline,
        dispatch: Dispatch,
    },
}

pub(crate) enum Materialize {
    Unrelated,
    /// Only the exact prior same-slot consumer can delay FSR resource reuse.
    /// Retry materialization at this marker, never reissue an accepted prefix.
    SlotBusy(Submission),
    CameraPending(Submission),
    Native {
        program: Program,
        publishes_canvas: bool,
    },
}

impl Marker {
    pub(crate) fn refers_to(&self, query: &impl nvn::ResourceQuery) -> bool {
        match self {
            Self::Origin(origin) => origin.refers_to(query),
            Self::Composite { draw, shaders, .. } => {
                draw.refers_to(query) || shaders.refers_to(query)
            }
            Self::Compute {
                packet, dispatch, ..
            } => {
                packet.single_stage().refers_to(query)
                    || matches!(dispatch, Dispatch::Indirect(args) if query.physical(args.address(), args.size()))
            }
        }
    }

    pub(crate) fn materialize(
        &self,
        scene: &mut State,
        device: &mut Device,
        resources: &Resources,
        space: &SharedSpace,
        pending_programs: &[Program],
    ) -> Result<Materialize, BootFault> {
        let (program, publishes_canvas) = match self {
            Self::Origin(origin) => {
                let cpu_camera =
                    try_read_cpu_camera(origin, resources, space, pending_programs)?;
                match scene.begin_origin(origin, cpu_camera.as_ref())? {
                    Capture::Unrelated => return Ok(Materialize::Unrelated),
                    Capture::SlotBusy(receipt) => return Ok(Materialize::SlotBusy(receipt)),
                    Capture::Ready(frame) => {
                        platform::frame_trace::event(
                            "nvn_scene_camera_mode",
                            format_args!(
                                "slot={} cpu_fast_path={}",
                                frame.slot(),
                                frame.has_camera(),
                            ),
                        );
                        (
                            device.compile(|r| r.capture_scene(&frame)).map_err(fault)?,
                            false,
                        )
                    }
                }
            }
            Self::Composite {
                draw,
                shaders,
                fragment,
                pipeline,
                effects,
            } => {
                if let Some(branch) = &scene.branch {
                    if let Some(receipt) = branch.frame.camera_pending().map_err(fault)? {
                        // Park only this guest queue at its existing scene marker.
                        // Never replay the already accepted origin.
                        return Ok(Materialize::CameraPending(receipt));
                    }
                }
                let Some(companion) = scene.compose(device, draw, shaders, fragment, *effects)?
                else {
                    return Ok(Materialize::Unrelated);
                };
                let publishes_canvas = companion.in_place;
                let mut recording = device.begin_recording();
                companion.encode(device, &mut recording, pipeline)?;
                let program = device.finish(recording).map_err(fault)?;
                scene.composed(companion, |original| {
                    resources
                        .scene_image_key(original)?
                        .ok_or_else(|| fault("FSR original composite has no exact backing"))
                })?;
                (program, publishes_canvas)
            }
            Self::Compute {
                stage,
                packet,
                pipeline,
                dispatch,
            } => {
                let Some(companion) =
                    scene.compute(device, *stage, packet, dispatch.clone(), |image| {
                        resources.scene_image_key(image.surface())
                    })?
                else {
                    return Ok(Materialize::Unrelated);
                };
                let mut recording = device.begin_recording();
                companion.encode(
                    device,
                    &mut recording,
                    packet,
                    pipeline,
                    scene.direct_pool_mut()?,
                )?;
                let program = device.finish(recording).map_err(fault)?;
                let publishes_canvas = companion.canvas.is_some();
                scene.computed(*stage, companion.canvas)?;
                (program, publishes_canvas)
            }
        };
        Ok(Materialize::Native {
            program,
            publishes_canvas,
        })
    }
}

/// Read the 336-byte guest camera UBO directly on CPU only when no active or
/// pending GPU writer touches that interval. Any overlap or guard falls back
/// cleanly to the GPU `camera.comp` + readback path.
fn try_read_cpu_camera(
    origin: &SceneOrigin,
    resources: &Resources,
    space: &SharedSpace,
    pending_programs: &[Program],
) -> Result<Option<[u8; CAMERA_BYTES as usize]>, BootFault> {
    let Some(loc) = origin.camera_cpu_location() else {
        return Ok(None);
    };
    let Some(phys_end) = loc.physical_address.checked_add(CAMERA_BYTES) else {
        return Ok(None);
    };
    let Some(pool_end) = loc.pool_offset.checked_add(CAMERA_BYTES) else {
        return Ok(None);
    };
    for program in pending_programs {
        if program.writes_raw(loc.physical_address, phys_end) {
            return Ok(None);
        }
        for access in program.texture_writes() {
            match resources.scene_image_key(&access.surface) {
                Ok(Some(img)) => {
                    if img.generation == loc.pool_serial
                        && img.offset < pool_end
                        && loc.pool_offset < img.offset.saturating_add(img.size)
                    {
                        return Ok(None);
                    }
                }
                _ => return Ok(None),
            }
        }
    }
    let mem = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?;
    let va = memory::GuestAddr::new(loc.cpu_address);
    if !mem.readable(va, CAMERA_BYTES) {
        return Ok(None);
    }
    let mut raw = [0u8; CAMERA_BYTES as usize];
    if resources.canonical_operand(loc.cpu_address, CAMERA_BYTES) {
        if mem.canonical_read(va, &mut raw).is_err() {
            return Ok(None);
        }
    } else if mem
        .cpu_guard()
        .is_some_and(|g| g.overlaps(loc.cpu_address, CAMERA_BYTES))
        || resources.has_in_flight_direct_write(loc.cpu_address, CAMERA_BYTES)?
    {
        return Ok(None);
    } else if mem.read(va, &mut raw).is_err() {
        return Ok(None);
    }
    Ok(Some(raw))
}
