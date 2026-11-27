//! Temporal reconstruction in the graphics queue, upstream of the actual
//! original composite. A frame lease is never a reusable guest program.
mod depth_probe;
pub(crate) mod diagnostic;
mod fade;
mod input;
mod lineage;
mod record;
mod timing;

use crate::{
    Device, Error, PhysicalSlice, Preparation, Submission, TextureInfo, TextureView,
    TextureViewInfo,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use native_vk::scene::{SLOTS, SceneDevice, SceneGpu, SdkCamera, SdkImage};
use std::sync::{Arc, Mutex};

pub use crate::readback::color::CapturedColor;
pub use crate::{
    program::window_trace::cuts::FadeReport,
    readback::{FadeValues, ImageSamples, OperandWords, PixelSummary, VertexInputs},
    renderer::{PresentPixelReport, ScenePixelSamples},
};
pub use depth_probe::{WORLD_DEPTH_C3_BYTES, WorldDepthRead};
pub use diagnostic::{CapturedFsr, CapturedTemporal, FsrCapture};
pub use fade::{DrawDiagnostics, FADE_FRAGMENT, FADE_VERTEX, FINAL_BLIT, FadeFetch, FadeOperand};
pub use input::{SceneHdr, SceneOrigin, whole_2d_extent};
pub use lineage::{PostprocessLineage, PostprocessRange};
pub use native_vk::SceneSettings;
pub use native_vk::scene::CAMERA_BYTES;
pub(crate) use record::SceneOp;
pub use timing::FsrTiming;

pub const FRAME_SLOTS: usize = SLOTS;

impl Device {
    pub fn scene_scratch(&self, bytes: u64) -> Result<PhysicalSlice, Error> {
        self.preparation.scene_scratch(bytes)
    }
}

impl Preparation {
    /// Scene-companion writable storage without a guest pool, host mapping,
    /// or upload. The consumer initializes only the data it actually needs.
    pub fn scene_scratch(&self, bytes: u64) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            Span {
                buffer: Buffer::new(self.context(), bytes, false)?,
                offset: 0,
                len: bytes,
            },
            true,
        ))
    }
}

pub struct Scene {
    owner: Arc<Shared>,
}

struct Shared {
    context: Arc<Context>,
    fault_bank: Arc<Buffer>,
    input: [u32; 2],
    capture_color: bool,
    history: Mutex<History>,
}

struct History {
    gpu: SceneGpu,
    slots: [Slot; SLOTS],
    previous: Option<(usize, u64)>,
    next: usize,
    live: Option<u64>,
    poisoned: bool,
}

struct Slot {
    output: Output,
    camera_packet: Arc<Buffer>,
    last_user: Option<Submission>,
}

#[derive(Clone)]
struct Output {
    sampled: TextureView,
    sdk: SdkImage,
}

#[derive(Clone)]
pub struct SceneFrame(Arc<Frame>);

struct Frame {
    owner: Arc<Shared>,
    epoch: u64,
    slot: usize,
    previous: Option<usize>,
    reset: bool,
    origin: SceneOrigin,
    output: Output,
    camera_packet: Arc<Buffer>,
    state: Mutex<FrameState>,
}

#[derive(Default)]
struct FrameState {
    captured: bool,
    resolved: bool,
    claimed_capture: bool,
    accepted_capture: Option<Submission>,
    camera: Option<SdkCamera>,
    accepted_resolve: Option<u64>,
}

pub enum SceneAdmission {
    Frame(SceneFrame),
    /// Only the slot's last actual branch consumer can release it.
    Retire(Submission),
}

impl Scene {
    pub fn new(
        device: &mut Device,
        settings: &SceneSettings,
        input: [u32; 2],
        capture_color: bool,
    ) -> Result<Self, Error> {
        if input[0] >= settings.output_width || input[1] >= settings.output_height {
            return Err(Error::Invalid(
                "FSR scene must be smaller than its output canvas",
            ));
        }
        device.enable_scene_window_trace([settings.output_width, settings.output_height]);
        let context = device.context().clone();
        let enabled = context
            .caps
            .fsr
            .clone()
            .ok_or(Error::Invalid("FSR not enabled on this device"))?;
        let gpu = unsafe {
            SceneGpu::new(
                SceneDevice {
                    instance: &context.instance,
                    device: &context.vk,
                    physical: context.physical,
                    allocator: context.renderer.allocator(),
                    limits: &context.caps.limits,
                    enabled,
                    owner: context.clone(),
                    motion_readback: capture_color,
                    compute_capture: context.renderer.compute_capture(None, "vk.scene"),
                },
                settings,
                input,
            )
        }
        .map_err(scene_error)?;
        let extent = [settings.output_width, settings.output_height, 1];
        let slots = (0..SLOTS)
            .map(|_| {
                Ok(Slot {
                    output: Output::new(device, extent, capture_color)?,
                    camera_packet: Buffer::readback(&context, SdkCamera::BYTES as u64)?,
                    last_user: None,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Self {
            owner: Arc::new(Shared {
                context,
                fault_bank: device.preparation.0.fault.buffer.clone(),
                input,
                capture_color,
                history: Mutex::new(History {
                    gpu,
                    slots: slots
                        .try_into()
                        .map_err(|_| Error::Invalid("scene slots"))?,
                    previous: None,
                    next: 0,
                    live: None,
                    poisoned: false,
                }),
            }),
        })
    }

    pub fn begin(&self, origin: SceneOrigin, epoch: u64) -> Result<SceneAdmission, Error> {
        if !origin.on_device(&self.owner.context) {
            return Err(Error::WrongDevice);
        }
        if origin.extent() != self.owner.input {
            return Err(Error::Invalid(
                "FSR input extent changed after qualification",
            ));
        }
        let mut state = self
            .owner
            .history
            .lock()
            .map_err(|_| Error::Invalid("FSR history poisoned"))?;
        if state.poisoned
            || state.live.is_some()
            || state.previous.is_some_and(|(_, prev)| epoch <= prev)
        {
            return Err(Error::Invalid(
                "scene epoch is not a fresh complete lineage",
            ));
        }
        let slot = state.next;
        let current = &state.slots[slot];
        if let Some(receipt) = &current.last_user
            && !receipt.completed()?
        {
            return Ok(SceneAdmission::Retire(receipt.clone()));
        }
        let (previous, reset) = state.previous.map_or((None, true), |(prev, prior)| {
            (Some(prev), prior.checked_add(1) != Some(epoch))
        });
        let output = current.output.clone();
        let camera_packet = current.camera_packet.clone();
        state.live = Some(epoch);
        Ok(SceneAdmission::Frame(SceneFrame(Arc::new(Frame {
            owner: Arc::clone(&self.owner),
            epoch,
            slot,
            previous,
            reset,
            origin,
            output,
            camera_packet,
            state: Mutex::new(FrameState::default()),
        }))))
    }
}

impl SceneFrame {
    /// At the existing composite boundary, acquire the exact origin receipt.
    /// Never wait inside the Vulkan recorder or while holding the renderer.
    pub fn camera_pending(&self) -> Result<Option<Submission>, Error> {
        let frame = &self.0;
        let mut state = frame
            .state
            .lock()
            .map_err(|_| Error::Invalid("FSR frame poisoned"))?;
        if state.camera.is_some() {
            return Ok(None);
        }
        let receipt = state
            .accepted_capture
            .as_ref()
            .ok_or(Error::Invalid("FSR origin not submitted"))?;
        if !receipt.completed()? {
            return Ok(Some(receipt.clone()));
        }
        let mapped = crate::readback::DiagnosticReadback::map(&frame.camera_packet)?;
        let packet = mapped
            .bytes()
            .get(..SdkCamera::BYTES)
            .ok_or(Error::Invalid("FSR camera packet size"))?;
        state.camera =
            Some(SdkCamera::from_packet(packet).map_err(|e| Error::Loader(e.to_string()))?);
        Ok(None)
    }

    pub fn slot(&self) -> usize {
        self.0.slot
    }

    pub fn input_extent(&self) -> [u32; 2] {
        self.0.owner.input
    }

    pub fn output_extent(&self) -> [u32; 2] {
        let [width, height, _] = self.0.output.sampled.surface().0.info.extent;
        [width, height]
    }

    pub fn hdr_identity(&self) -> u64 {
        self.0.origin.hdr_identity()
    }

    /// The exact original HDR sampled at resolve, not the reconstructed image.
    pub fn original_hdr(&self) -> &crate::Surface {
        self.0.origin.hdr.surface()
    }

    /// Before that canvas is published, the caller records the real composite
    /// and the rest of its private lineage sampling this view.
    pub fn sampled_output(&self) -> &TextureView {
        &self.0.output.sampled
    }

    /// Bind slot reuse to the accepted final companion, not merely to FSR
    /// reconstruction or to a recording ordinal. No queue-wide drain.
    pub fn finish(&self, last_consumer: Submission) -> Result<(), Error> {
        let frame = &self.0;
        if !Arc::ptr_eq(&frame.owner.context, &last_consumer.timeline.ctx) {
            return Err(Error::WrongDevice);
        }
        let mut history = frame
            .owner
            .history
            .lock()
            .map_err(|_| Error::Invalid("FSR history poisoned"))?;
        let state = frame
            .state
            .lock()
            .map_err(|_| Error::Invalid("FSR frame poisoned"))?;
        if history.live != Some(frame.epoch)
            || history.poisoned
            || state.accepted_capture.is_none()
            || state
                .accepted_resolve
                .is_none_or(|value| value > last_consumer.value())
        {
            return Err(Error::Invalid(
                "scene branch has no original accepted reconstruction",
            ));
        }
        // The next frame also reads this frame's raw camera. Its own final
        // producer is a conservative bound for that extra physical use.
        if let Some(previous) = frame.previous {
            history.slots[previous].last_user = Some(last_consumer.clone());
        }
        history.slots[frame.slot].last_user = Some(last_consumer);
        history.previous = Some((frame.slot, frame.epoch));
        history.next = (frame.slot + 1) % SLOTS;
        history.live = None;
        Ok(())
    }
}

impl Output {
    fn new(device: &mut Device, extent: [u32; 3], capture_color: bool) -> Result<Self, Error> {
        let format = vk::Format::R16G16B16A16_SFLOAT;
        let sampled = vk::ImageUsageFlags::SAMPLED;
        let storage = vk::ImageUsageFlags::STORAGE;
        let surface = device.create_texture(TextureInfo {
            format,
            extent,
            kind: vk::ImageType::TYPE_2D,
            levels: 1,
            layers: 1,
            samples: 1,
            usage: sampled
                | storage
                | if capture_color {
                    vk::ImageUsageFlags::TRANSFER_SRC
                } else {
                    vk::ImageUsageFlags::empty()
                },
            flags: vk::ImageCreateFlags::empty(),
        })?;
        // The SDK owns its identity storage view. Keep only the sampled view
        // the guest companion uses, including its alpha-one contract.
        let sdk = unsafe {
            SdkImage::new(
                surface.0.handle,
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D {
                        width: extent[0],
                        height: extent[1],
                        depth: extent[2],
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(surface.0.info.usage),
            )
        }
        .map_err(|error| Error::Loader(error.to_string()))?;
        let view = TextureViewInfo {
            format,
            usage: sampled,
            kind: vk::ImageViewType::TYPE_2D,
            aspects: vk::ImageAspectFlags::COLOR,
            levels: 0..1,
            layers: 0..1,
            swizzle: [
                vk::ComponentSwizzle::IDENTITY,
                vk::ComponentSwizzle::IDENTITY,
                vk::ComponentSwizzle::IDENTITY,
                vk::ComponentSwizzle::ONE,
            ],
        };
        Ok(Self {
            sampled: device.texture_view(&surface, view)?,
            sdk,
        })
    }
}

fn scene_error(error: native_vk::Error) -> Error {
    Error::Loader(format!("FSR scene: {error:?}"))
}
