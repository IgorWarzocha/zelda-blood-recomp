//! Game-specific postprocess lineage before presentation. Unknown shader
//! launches are not candidates; no present-time scan selects a color source.
mod buffers;
mod composite;
pub(in crate::graphics) mod depth_probe;
mod lineage;
mod marker;
mod origin;
mod pixels;
mod postprocess;
mod quality;

use super::{BootFault, fault};
use nvn::{
    Device, Draw, Pipeline, Recording, ShaderPacket, Submission, Surface, TextureView,
    scene::{
        FRAME_SLOTS, FsrCapture, ImageSamples, Scene, SceneAdmission, SceneFrame, SceneOrigin,
        ScenePixelSamples, SceneSettings,
    },
};
use shader::native::ScenePostprocessStage as Stage;

pub(super) use super::guest_memory::SceneImageKey as ImageKey;
pub(crate) use buffers::Dispatch;
pub(crate) use composite::Effects;
pub(crate) use marker::{Marker, Materialize};
pub(super) use pixels::Join as PixelJoin;
pub(crate) use postprocess::Compute;
pub(in crate::graphics) use quality::world_input_enabled;

pub(crate) struct State {
    native: Scene,
    epoch: u64,
    accepted: u64,
    branch: Option<Branch>,
    lineage_trigger: Option<std::path::PathBuf>,
    pixel_capture: bool,
    quality_capture: Option<std::path::PathBuf>,
    world: quality::World,
    pixels: Option<pixels::Capture>,
    lineages: [postprocess::Lineage; FRAME_SLOTS],
    composites: [composite::Cache; FRAME_SLOTS],
}

struct Branch {
    frame: SceneFrame,
    phase: Phase,
}

enum Phase {
    Composite,
    Compute(Stage),
    AwaitCanvas(Surface),
    Accepted { _canvas: Surface },
}

struct ImageBinding {
    pub original: Surface,
    pub private: Surface,
}

enum Capture {
    Unrelated,
    Ready(SceneFrame),
    SlotBusy(Submission),
}

pub(crate) struct Composite {
    frame: SceneFrame,
    draw: Draw,
    shaders: ShaderPacket,
    output: ImageBinding,
}

impl Composite {
    pub(crate) fn encode(
        &self,
        device: &Device,
        recording: &mut Recording,
        pipeline: &Pipeline,
        sample_hdr: Option<&ImageSamples>,
        capture: Option<&FsrCapture>,
    ) -> Result<(), BootFault> {
        device
            .record(recording, |recorder| {
                if let Some(capture) = capture {
                    capture.reconstruct(recorder)?;
                } else {
                    recorder.reconstruct_scene(&self.frame)?;
                }
                // The qualified resolve has already made the exact original
                // HDR representation current. Nothing here writes that HDR.
                if let Some(sample) = sample_hdr {
                    recorder.record_image_samples(sample)?;
                }
                recorder.draw(pipeline, &self.shaders, &self.draw)
            })
            .map_err(fault)
    }
}

impl State {
    pub(crate) fn new(
        device: &mut Device,
        settings: &SceneSettings,
        input: [u32; 2],
    ) -> Result<Self, BootFault> {
        let quality_capture =
            quality::configure(input, [settings.output_width, settings.output_height]);
        let world = quality::World::new(quality_capture.as_deref());
        Ok(Self {
            native: Scene::new(device, settings, input, quality_capture.is_some())
                .map_err(fault)?,
            epoch: 0,
            accepted: 0,
            branch: None,
            lineage_trigger: lineage::trigger(),
            pixel_capture: std::env::var_os("ZELDA_NVN_SCENE_PIXELS").is_some_and(|v| v == "1"),
            quality_capture,
            world,
            pixels: None,
            lineages: std::array::from_fn(|_| Default::default()),
            composites: std::array::from_fn(|_| Default::default()),
        })
    }

    /// Called at the exact original reader's ordered position, before its
    /// draw. Repeated origin-reader use cannot capture another frame mid-epoch.
    fn begin_origin(
        &mut self,
        device: &mut Device,
        facts: &SceneOrigin,
    ) -> Result<Capture, BootFault> {
        if self.branch.is_some() {
            return Ok(Capture::Unrelated);
        }
        match self
            .native
            .begin(facts.clone(), self.epoch)
            .map_err(fault)?
        {
            SceneAdmission::Retire(receipt) => Ok(Capture::SlotBusy(receipt)),
            SceneAdmission::Frame(frame) => {
                self.world.join_depth(facts);
                device.mark_scene_world_origin(
                    self.epoch,
                    facts.hdr_surface(),
                    facts.depth_surface(),
                );
                self.lineages[frame.slot()].reset();
                self.branch = Some(Branch {
                    frame: frame.clone(),
                    phase: Phase::Composite,
                });
                Ok(Capture::Ready(frame))
            }
        }
    }

    /// Qualify only the known original composite that actually samples this
    /// epoch's HDR. The caller records reconstruction immediately before the
    /// companion draw, retaining its original low-resolution draw too.
    pub(crate) fn compose(
        &mut self,
        device: &mut Device,
        draw: &Draw,
        shaders: &ShaderPacket,
        effects: Effects,
    ) -> Result<Option<Composite>, BootFault> {
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        if !matches!(branch.phase, Phase::Composite) {
            return Err(fault("FSR composite repeated in one HDR epoch"));
        }
        let companion = composite::plan(
            &mut self.composites[branch.frame.slot()],
            device,
            &branch.frame,
            draw,
            shaders,
            effects,
        )?;
        Ok(Some(Composite {
            frame: branch.frame.clone(),
            draw: companion.draw,
            shaders: companion.shaders,
            output: ImageBinding {
                original: companion.original_target,
                private: companion.private_target,
            },
        }))
    }

    pub(crate) fn composed(
        &mut self,
        proof: Composite,
        image_key: impl FnOnce(&Surface) -> Result<ImageKey, BootFault>,
    ) -> Result<(), BootFault> {
        let branch = self
            .branch
            .as_mut()
            .ok_or_else(|| fault("FSR composite lost its origin"))?;
        if !matches!(branch.phase, Phase::Composite) {
            return Err(fault("FSR composite proof used outside its epoch"));
        }
        let key = image_key(&proof.output.original)?;
        self.lineages[branch.frame.slot()].composite(key, proof.output.private)?;
        branch.phase = Phase::Compute(Stage::TileClassify);
        Ok(())
    }

    fn sample_hdr(
        &mut self,
        device: &mut Device,
        composite: &Composite,
    ) -> (Option<ImageSamples>, Option<FsrCapture>) {
        let hdr = composite.frame.original_hdr();
        let world = device.finish_scene_world_trace(self.epoch, hdr);
        let quality = if world.is_some() {
            self.world.directory(self.epoch)
        } else {
            quality::take_armed(&mut self.quality_capture)
        };
        let Some(mut pixels) = pixels::Capture::begin(
            self.pixel_capture,
            self.epoch,
            self.accepted.saturating_add(1),
            hdr,
            quality,
        ) else {
            return (None, None);
        };
        pixels.join.world = world;
        if pixels.join.world.is_some() {
            pixels.join.depth_source = self.world.depth.take();
        }
        let capture = if pixels.join.quality.is_some() && pixels.join.hdr_writer.is_some() {
            match FsrCapture::new(
                device,
                &composite.frame,
                pixels.join.world.is_some(),
                quality::pass_cuts_enabled(),
            ) {
                Ok(capture) => {
                    pixels.samples.fsr(&capture);
                    eprintln!("FSR capture selected scene epoch={}", self.epoch);
                    Some(capture)
                }
                Err(error) => {
                    eprintln!("FSR capture epoch={} unavailable: {error}", self.epoch);
                    None
                }
            }
        } else {
            None
        };
        let sample = pixels.hdr(device, hdr);
        self.pixels = Some(pixels);
        (sample, capture)
    }

    fn sample_canvas(
        &mut self,
        device: &Device,
        recording: &mut Recording,
        canvas: &Surface,
    ) -> Result<(), BootFault> {
        if let Some(pixels) = &mut self.pixels {
            pixels.canvas(device, recording, canvas)?;
        }
        Ok(())
    }

    /// The compute planner consumes the retained composite and advances only
    /// at an actual qualified recorded branch operation.
    pub(crate) fn compute(
        &mut self,
        device: &mut Device,
        stage: Stage,
        packet: &std::sync::Arc<super::guest_shaders::StagePacket>,
        dispatch: Dispatch,
        image_key: impl Fn(&TextureView) -> Result<Option<ImageKey>, BootFault>,
    ) -> Result<Option<Compute>, BootFault> {
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        let Phase::Compute(next) = &branch.phase else {
            return Err(fault("FSR compute does not follow its original composite"));
        };
        if *next != stage {
            return Err(fault(("unexpected FSR compute stage", *next, stage)));
        }
        self.lineages[branch.frame.slot()]
            .prepare(device, &branch.frame, stage, packet, dispatch, image_key)
            .map(Some)
    }

    /// Call after recording the companion stage's real dispatch. Only the
    /// neural final writer supplies the canonical canvas it actually wrote.
    pub(crate) fn computed(
        &mut self,
        stage: Stage,
        canvas: Option<Surface>,
    ) -> Result<(), BootFault> {
        let branch = self
            .branch
            .as_mut()
            .ok_or_else(|| fault("FSR compute has no HDR origin"))?;
        let Phase::Compute(next) = &mut branch.phase else {
            return Err(fault("FSR compute does not follow its original composite"));
        };
        if *next != stage || canvas.is_some() != (stage == Stage::Neural) {
            return Err(fault(
                "wrong FSR compute transition or canonical canvas ownership",
            ));
        }
        *next = match stage {
            Stage::TileClassify => Stage::TileResolve,
            Stage::TileResolve => Stage::Pack,
            Stage::Pack => Stage::Neural,
            Stage::Neural => {
                branch.phase = Phase::AwaitCanvas(canvas.unwrap());
                return Ok(());
            }
            Stage::Composite => return Err(fault("composite is not a compute companion")),
        };
        Ok(())
    }

    /// Called after the exact final companion receipt has been accepted. It
    /// frees the temporal slot for reuse only after that consumer completes.
    pub(crate) fn accepted(
        &mut self,
        device: &mut Device,
        receipt: Submission,
    ) -> Result<(), BootFault> {
        let branch = self
            .branch
            .as_mut()
            .ok_or_else(|| fault("FSR acceptance has no HDR origin"))?;
        let Phase::AwaitCanvas(canvas) = &branch.phase else {
            return Err(fault(
                "FSR acceptance precedes the actual full-canvas writer",
            ));
        };
        if canvas.last_write_value() != Some(receipt.value()) {
            return Err(fault(
                "FSR canvas not written by its exact accepted companion",
            ));
        }
        let producer = receipt.value();
        branch.frame.finish(receipt).map_err(fault)?;
        if let Some(pixels) = &mut self.pixels {
            // This receipt is after the source copy. A stable accepted writer
            // brackets it; a refresh or intervening write makes it ambiguous.
            if branch.frame.original_hdr().last_write_value() != pixels.join.hdr_writer {
                pixels.join.hdr_writer = None;
            }
            pixels.join.canvas_writer = Some(producer);
            if pixels.join.grid {
                device.begin_scene_window_trace(self.epoch, canvas, producer);
            }
            eprintln!(
                "nvn.scene_pixels canvas_accepted epoch={} scene={} hdr_id={:#x} hdr_writer={:?} canvas_id={:#x} canvas_writer={producer}; guest present pending",
                pixels.join.epoch,
                pixels.join.scene,
                pixels.join.hdr_id,
                pixels.join.hdr_writer,
                canvas.identity(),
            );
        }
        self.accepted = self.accepted.saturating_add(1);
        if self.accepted.is_power_of_two() {
            eprintln!(
                "nvn: FSR ordered scene accepted={} epoch={} hdr={:#x} canvas={:#x} input={:?} output={:?} producer={producer}; not a displayed frame",
                self.accepted,
                self.epoch,
                branch.frame.hdr_identity(),
                canvas.identity(),
                branch.frame.input_extent(),
                branch.frame.output_extent(),
            );
        }
        branch.phase = Phase::Accepted {
            _canvas: canvas.clone(),
        };
        if self.accepted == 8 && std::env::var_os("ZELDA_NVN_PREFLIGHT_EIGHT_SCENES").is_some() {
            return Err(fault(
                "diagnostic stop after eighth accepted FSR canvas; display unverified",
            ));
        }
        Ok(())
    }

    /// Ensure an active scene epoch has its final writer before WSI can
    /// accept the actual downstream guest image. Movies have no scene.
    pub(crate) fn before_present(&self) -> Result<(), BootFault> {
        if self
            .branch
            .as_ref()
            .is_some_and(|branch| !matches!(branch.phase, Phase::Accepted { .. }))
        {
            return Err(fault("present crossed an unconsumed FSR scene epoch"));
        }
        self.epoch
            .checked_add(1)
            .ok_or_else(|| fault("FSR epoch exhausted"))?;
        Ok(())
    }

    pub(super) fn take_pixels(&mut self) -> Option<(PixelJoin, ScenePixelSamples)> {
        self.pixels.take().map(|p| (p.join, p.samples))
    }

    /// Advance after the guest's retained present handoff, not a HUD redraw.
    /// The host presentation owner reports eventual WSI acceptance separately.
    pub(crate) fn after_present(&mut self, device: &mut Device) {
        self.epoch += 1;
        self.branch = None;
        self.world.next_epoch(device, self.epoch);
    }
}
