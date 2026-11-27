//! Native list variants retain markers, not temporal command buffers.
//! Ordinary cached chunks continue to submit unchanged across frame epochs.
use super::{BootFault, Capture, Dispatch, Effects, State, fault};
use crate::graphics::{guest_memory::Resources, guest_shaders::StagePacket};
use nvn::{Device, Draw, Pipeline, Program, ShaderPacket, Submission, scene::SceneOrigin};
use shader::native::ScenePostprocessStage as Stage;
use std::sync::Arc;

pub(crate) enum Marker {
    WorldDepth(super::depth_probe::Candidate),
    /// Insert immediately before the original reader, after the real depth and
    /// camera writes. This typed origin is retained when the variant seals.
    Origin(SceneOrigin),
    /// Immediately after the unchanged original draw and before later effects.
    Composite {
        draw: Box<Draw>,
        shaders: ShaderPacket,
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
            Self::WorldDepth(input) => {
                query.surface(&input.hdr)
                    || query.surface(&input.depth)
                    || query.physical(input.bank.address(), input.bank.size())
            }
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
    ) -> Result<Materialize, BootFault> {
        let (program, publishes_canvas) = match self {
            Self::WorldDepth(input) => {
                if scene.branch.is_some() {
                    return Ok(Materialize::Unrelated);
                }
                let Some(program) = scene.world.capture_depth(device, scene.epoch, input) else {
                    return Ok(Materialize::Unrelated);
                };
                device.mark_scene_projection_source(scene.epoch, "pre_depth", &input.bank, || {
                    resources.projection_watch_address(&input.bank)
                });
                (program, false)
            }
            Self::Origin(origin) => match scene.begin_origin(device, origin)? {
                Capture::Unrelated => return Ok(Materialize::Unrelated),
                Capture::SlotBusy(receipt) => return Ok(Materialize::SlotBusy(receipt)),
                Capture::Ready(frame) => {
                    let bank = origin.diagnostic_camera();
                    device.mark_scene_projection_source(scene.epoch, "fsr_origin", bank, || {
                        resources.projection_watch_address(bank)
                    });
                    (
                        device.compile(|r| r.capture_scene(&frame)).map_err(fault)?,
                        false,
                    )
                }
            },
            Self::Composite {
                draw,
                shaders,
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
                let Some(companion) = scene.compose(device, draw, shaders, *effects)? else {
                    return Ok(Materialize::Unrelated);
                };
                if let Some(trace) = device.postprocess_lineage() {
                    trace.watch(
                        "companion_composite",
                        Some(&companion.output.private),
                        Vec::new(),
                    );
                }
                let mut recording = device.begin_recording();
                let (hdr, capture) = scene.sample_hdr(device, &companion);
                companion.encode(
                    device,
                    &mut recording,
                    pipeline,
                    hdr.as_ref(),
                    capture.as_ref(),
                )?;
                let program = device.finish(recording).map_err(fault)?;
                if let Some(trace) = device.postprocess_lineage() {
                    trace.companion("companion_composite", &program);
                }
                scene.composed(companion, |original| {
                    resources
                        .scene_image_key(original)?
                        .ok_or_else(|| fault("FSR original composite has no exact backing"))
                })?;
                (program, false)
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
                if let Some(trace) = device.postprocess_lineage() {
                    companion.nominate_lineage(trace, packet);
                }
                let mut recording = device.begin_recording();
                companion.encode(device, &mut recording, packet, pipeline)?;
                if let Some(canvas) = &companion.canvas {
                    scene.sample_canvas(device, &mut recording, canvas)?;
                }
                let program = device.finish(recording).map_err(fault)?;
                if let Some(trace) = device.postprocess_lineage() {
                    trace.companion(super::lineage::companion_product(*stage), &program);
                }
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
