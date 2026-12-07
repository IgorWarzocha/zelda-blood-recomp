//! Game-specific postprocess lineage before presentation. Unknown shader
//! launches are not candidates; no present-time scan selects a color source.
mod buffers;
mod composite;
mod marker;
mod origin {
    //! Only the original retained reader can nominate a scene. Resolve its real
    //! slot-ten descriptor and GPU-visible UBO at that command's ordered position.
    use super::{BootFault, Marker, fault};
    use crate::graphics::{
        guest_memory::{DescriptorPool, ReadResources as Resources, TextureUsage},
        guest_shaders::Range,
        native_backend::{DeviceModes, Preparation as Device},
    };
    use nvn::{
        Draw,
        scene::{CAMERA_BYTES, SceneHdr, SceneOrigin},
    };

    impl Marker {
        pub(crate) fn origin(
            device: &mut Device,
            resources: &Resources,
            draw: &Draw,
            fragment_texture: u64,
            raw: Range,
            directory: Option<&DescriptorPool>,
            modes: DeviceModes,
        ) -> Result<Option<Self>, BootFault> {
            let Some(color_zero) = draw.colors.first().and_then(Option::as_ref) else {
                return Ok(None);
            };
            let Some(directory) = directory else {
                return Ok(None);
            };
            let descriptor = (fragment_texture & 0xfffff) as u32;
            let Some(texture) = resources.texture_descriptor(directory, descriptor, false)? else {
                return Ok(None);
            };
            let sampled = texture
                .prepare_view(TextureUsage::Sampled)?
                .realize_prepared(device)?;
            let Some(hdr) = SceneHdr::qualify(sampled, color_zero).map_err(fault)? else {
                return Ok(None);
            };
            let depth = draw
                .depth
                .clone()
                .ok_or_else(|| fault("FSR original scene lacks actual depth"))?;
            if raw.address == 0 || raw.size < CAMERA_BYTES {
                return Err(fault(
                    "FSR original camera UBO0 lacks its complete GPU interval",
                ));
            }
            let camera = device.binding(raw.address, CAMERA_BYTES).map_err(fault)?;
            if !modes.negative_one_to_one {
                return Err(fault("FSR origin uses unexpected clip depth"));
            }
            Ok(Some(Self::Origin(
                SceneOrigin::new(hdr, depth, camera).map_err(fault)?,
            )))
        }
    }
}
mod postprocess;

use super::{BootFault, fault};
use crate::graphics::guest_shaders::{SceneDirectPool, StagePacket};
use nvn::{
    Device, Draw, Pipeline, Recording, ShaderPacket, Submission, Surface, TextureView,
    scene::{FRAME_SLOTS, Scene, SceneAdmission, SceneFrame, SceneOrigin, SceneSettings},
};
use shader::native::ScenePostprocessStage as Stage;

pub(super) use super::guest_memory::SceneImageKey as ImageKey;
pub(crate) use buffers::Dispatch;
pub(crate) use composite::Effects;
pub(crate) use marker::{Marker, Materialize};
pub(crate) use postprocess::Compute;

pub(crate) struct State {
    native: Scene,
    epoch: u64,
    branch: Option<Branch>,
    lineages: [postprocess::Lineage; FRAME_SLOTS],
    composites: [composite::Cache; FRAME_SLOTS],
    direct: [SceneDirectPool; FRAME_SLOTS],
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
    pub(crate) in_place: bool,
}

impl Composite {
    pub(crate) fn encode(
        &self,
        device: &Device,
        recording: &mut Recording,
        pipeline: &Pipeline,
    ) -> Result<(), BootFault> {
        device
            .record(recording, |recorder| {
                recorder.reconstruct_scene(&self.frame)?;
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
        Ok(Self {
            native: Scene::new(device, settings, input, false).map_err(fault)?,
            epoch: 0,
            branch: None,
            lineages: std::array::from_fn(|_| Default::default()),
            composites: std::array::from_fn(|_| Default::default()),
            direct: std::array::from_fn(|_| Default::default()),
        })
    }

    /// True when the active branch still awaits GPU camera readback and needs
    /// its Origin capture flushed before Composite can observe it.
    pub(crate) fn needs_origin_flush(&self) -> bool {
        self.branch
            .as_ref()
            .is_some_and(|branch| !branch.frame.has_camera())
    }

    /// Called at the exact original reader's ordered position, before its
    /// draw. Repeated origin-reader use cannot capture another frame mid-epoch.
    fn begin_origin(
        &mut self,
        facts: &SceneOrigin,
        cpu_camera: Option<&[u8; nvn::scene::CAMERA_BYTES as usize]>,
    ) -> Result<Capture, BootFault> {
        if self.branch.is_some() {
            return Ok(Capture::Unrelated);
        }
        match self
            .native
            .begin_with_cpu_camera(facts.clone(), self.epoch, cpu_camera)
            .map_err(fault)?
        {
            SceneAdmission::Retire(receipt) => Ok(Capture::SlotBusy(receipt)),
            SceneAdmission::Frame(frame) => {
                self.lineages[frame.slot()].reset();
                self.direct[frame.slot()].reset();
                self.branch = Some(Branch {
                    frame: frame.clone(),
                    phase: Phase::Composite,
                });
                Ok(Capture::Ready(frame))
            }
        }
    }

    pub(crate) fn direct_pool_mut(&mut self) -> Result<&mut SceneDirectPool, BootFault> {
        let slot = self
            .branch
            .as_ref()
            .ok_or_else(|| fault("FSR direct pool has no active epoch"))?
            .frame
            .slot();
        Ok(&mut self.direct[slot])
    }

    /// Qualify only the known original composite that actually samples this
    /// epoch's HDR. The caller records reconstruction immediately before the
    /// companion draw, retaining its original low-resolution draw too.
    pub(crate) fn compose(
        &mut self,
        device: &mut Device,
        draw: &Draw,
        shaders: &ShaderPacket,
        fragment: &StagePacket,
        effects: Effects,
    ) -> Result<Option<Composite>, BootFault> {
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        if !matches!(branch.phase, Phase::Composite) {
            return Ok(None);
        }
        let slot = branch.frame.slot();
        let Some(companion) = composite::plan(
            &mut self.composites[slot],
            &mut self.direct[slot],
            device,
            &branch.frame,
            draw,
            shaders,
            fragment,
            effects,
        )? else {
            return Ok(None);
        };
        Ok(Some(Composite {
            frame: branch.frame.clone(),
            draw: companion.draw,
            shaders: companion.shaders,
            output: ImageBinding {
                original: companion.original_target,
                private: companion.private_target,
            },
            in_place: companion.in_place,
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
        if proof.in_place {
            branch.phase = Phase::AwaitCanvas(proof.output.original);
            return Ok(());
        }
        let key = image_key(&proof.output.original)?;
        self.lineages[branch.frame.slot()].composite(key, proof.output.private)?;
        branch.phase = Phase::Compute(Stage::TileClassify);
        Ok(())
    }

    fn abandon_branch(&mut self, reason: &'static str) -> Result<(), BootFault> {
        if let Some(branch) = self.branch.take() {
            let slot = branch.frame.slot();
            branch.frame.abandon().map_err(fault)?;
            self.lineages[slot].reset();
            eprintln!("nvn.scene: abandoned optional FSR epoch ({reason}); presenting original frame");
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
        if matches!(branch.phase, Phase::Accepted { .. }) {
            return Ok(None);
        }
        let Phase::Compute(next) = &branch.phase else {
            self.abandon_branch("FSR compute did not follow a qualified composite")?;
            return Ok(None);
        };
        if *next != stage {
            self.abandon_branch("FSR compute stage out of sequence")?;
            return Ok(None);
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
        _device: &mut Device,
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
        branch.frame.finish(receipt).map_err(fault)?;
        branch.phase = Phase::Accepted {
            _canvas: canvas.clone(),
        };
        Ok(())
    }

    /// Ensure an active scene epoch has its final writer before WSI can
    /// accept the actual downstream guest image. Movies have no scene.
    pub(crate) fn before_present(&mut self) -> Result<(), BootFault> {
        if self
            .branch
            .as_ref()
            .is_some_and(|branch| !matches!(branch.phase, Phase::Accepted { .. }))
        {
            self.abandon_branch("present crossed an unconsumed FSR scene epoch")?;
        }
        self.epoch
            .checked_add(1)
            .ok_or_else(|| fault("FSR epoch exhausted"))?;
        Ok(())
    }

    /// Advance after the guest's retained present handoff, not a HUD redraw.
    /// The host presentation owner reports eventual WSI acceptance separately.
    pub(crate) fn after_present(&mut self) {
        self.epoch += 1;
        self.branch = None;
    }
}
