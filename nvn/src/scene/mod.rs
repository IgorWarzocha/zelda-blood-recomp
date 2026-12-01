//! Temporal reconstruction in the graphics queue, upstream of the actual
//! original composite. A frame lease is never a reusable guest program.
mod input;
mod record;

use crate::{
    Device, Error, PhysicalSlice, Preparation, Submission, TextureInfo, TextureView,
    TextureViewInfo,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use native_vk::scene::{SLOTS, SceneDevice, SceneGpu, SdkCamera, SdkImage};
use std::sync::{Arc, Mutex};

pub use input::{CameraCpuLocation, SceneHdr, SceneOrigin, whole_2d_extent};
pub use native_vk::SceneSettings;
pub use native_vk::scene::CAMERA_BYTES;
pub(crate) use record::SceneOp;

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
    cpu_camera: Option<[[f32; 4]; 21]>,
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
    accepted_resolve: Option<Submission>,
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
                    cpu_camera: None,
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
        self.begin_with_cpu_camera(origin, epoch, None)
    }

    pub fn begin_with_cpu_camera(
        &self,
        origin: SceneOrigin,
        epoch: u64,
        cpu_bytes: Option<&[u8; CAMERA_BYTES as usize]>,
    ) -> Result<SceneAdmission, Error> {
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
        let parsed_cpu = cpu_bytes.map(parse_camera_ubo);
        let prev_cpu = previous.and_then(|prev| state.slots[prev].cpu_camera);
        let cpu_sdk_camera = parsed_cpu.as_ref().and_then(|cur| {
            // If we have a previous frame without a forced reset, we must also
            // have its exact CPU camera to match camera.comp's cut detection.
            if !reset && previous.is_some() && prev_cpu.is_none() {
                return None;
            }
            compute_cpu_sdk_camera(cur, prev_cpu.as_ref(), self.owner.input, reset)
        });
        state.slots[slot].cpu_camera = parsed_cpu;
        let output = state.slots[slot].output.clone();
        let camera_packet = state.slots[slot].camera_packet.clone();
        state.live = Some(epoch);
        let mut frame_state = FrameState::default();
        frame_state.camera = cpu_sdk_camera;
        Ok(SceneAdmission::Frame(SceneFrame(Arc::new(Frame {
            owner: Arc::clone(&self.owner),
            epoch,
            slot,
            previous,
            reset,
            origin,
            output,
            camera_packet,
            state: Mutex::new(frame_state),
        }))))
    }
}

impl SceneFrame {
    pub fn has_camera(&self) -> bool {
        self.0
            .state
            .lock()
            .map(|state| state.camera.is_some())
            .unwrap_or(false)
    }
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
                .as_ref()
                .is_none_or(|resolve| resolve.value() > last_consumer.value())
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

    /// Safely abandon an uncompleted optional FSR companion epoch without
    /// breaking physical slot retirement. Resets temporal history so the next
    /// frame starts clean.
    pub fn abandon(&self) -> Result<(), Error> {
        let frame = &self.0;
        let mut history = frame
            .owner
            .history
            .lock()
            .map_err(|_| Error::Invalid("FSR history poisoned"))?;
        let state = frame
            .state
            .lock()
            .map_err(|_| Error::Invalid("FSR frame poisoned"))?;
        if history.live != Some(frame.epoch) {
            return Ok(());
        }
        if let Some(last) = state
            .accepted_resolve
            .as_ref()
            .or(state.accepted_capture.as_ref())
        {
            if let Some(previous) = frame.previous {
                history.slots[previous].last_user = Some(last.clone());
            }
            history.slots[frame.slot].last_user = Some(last.clone());
        }
        history.previous = None;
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

fn parse_camera_ubo(raw: &[u8; CAMERA_BYTES as usize]) -> [[f32; 4]; 21] {
    let mut rows = [[0.0f32; 4]; 21];
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, dst) in row.iter_mut().enumerate() {
            let offset = (r * 4 + c) * 4;
            *dst = f32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap());
        }
    }
    rows
}

fn finite4(v: [f32; 4]) -> bool {
    v.iter().all(|x| x.is_finite())
}

/// Exact CPU mirror of `vk/src/gpu/game/scene/camera.comp` for the 28-byte
/// `SdkCamera` packet. Returns `None` on invalid camera data so the GPU shader
/// and fault bank remain authoritative for fault reporting.
fn compute_cpu_sdk_camera(
    current: &[[f32; 4]; 21],
    previous: Option<&[[f32; 4]; 21]>,
    input: [u32; 2],
    forced_reset: bool,
) -> Option<SdkCamera> {
    if !current.iter().all(|v| finite4(*v)) {
        return None;
    }
    let near_plane = current[14][0];
    let far_plane = current[14][1];
    if !(near_plane > 0.0
        && far_plane > near_plane
        && current[7][0] > 0.0
        && current[8][1] > 0.0
        && (current[10][2] + 1.0).abs() < 1e-5
        && current[10][3].abs() < 1e-5
        && current[9][3] < 0.0)
    {
        return None;
    }
    let span = far_plane - near_plane;
    if !((current[9][2] + (far_plane + near_plane) / span).abs() < 1e-4
        && (current[9][3] + 2.0 * far_plane * near_plane / span).abs() < 1e-4)
    {
        return None;
    }
    // Column-major mat4 clip matrix: now[c][r] = current[r + 3][c].
    let mut now = [[0.0f32; 4]; 4];
    for r in 0..4 {
        for c in 0..4 {
            now[c][r] = current[r + 3][c];
        }
    }
    if !mat4_invertible(now) {
        return None;
    }
    let cut = match previous {
        None => true,
        Some(prev) => {
            let old_valid = prev.iter().all(|v| finite4(*v));
            let dx = current[11][3] - prev[11][3];
            let dy = current[12][3] - prev[12][3];
            let dz = current[13][3] - prev[13][3];
            let delta_sq = dx * dx + dy * dy + dz * dz;
            let fwd_dot = current[2][0] * prev[2][0]
                + current[2][1] * prev[2][1]
                + current[2][2] * prev[2][2];
            !old_valid
                || delta_sq > 400.0
                || fwd_dot < 0.5
                || prev[7][0] <= 0.0
                || (current[7][0] / prev[7][0] - 1.0).abs() > 0.1
        }
    };
    let reset = forced_reset || cut;
    let width = input[0] as f32;
    let height = input[1] as f32;
    let jitter = [-current[7][2] * width * 0.5, current[8][2] * height * 0.5];
    let fov_y = 2.0_f32 * (1.0_f32 / current[8][1]).atan();
    SdkCamera::new(jitter, reset, fov_y, near_plane, far_plane).ok()
}

fn mat4_invertible(m: [[f32; 4]; 4]) -> bool {
    let c00 = m[2][2] * m[3][3] - m[3][2] * m[2][3];
    let c02 = m[1][2] * m[3][3] - m[3][2] * m[1][3];
    let c03 = m[1][2] * m[2][3] - m[2][2] * m[1][3];

    let c04 = m[2][1] * m[3][3] - m[3][1] * m[2][3];
    let c06 = m[1][1] * m[3][3] - m[3][1] * m[1][3];
    let c07 = m[1][1] * m[2][3] - m[2][1] * m[1][3];

    let c08 = m[2][1] * m[3][2] - m[3][1] * m[2][2];
    let c10 = m[1][1] * m[3][2] - m[3][1] * m[1][2];
    let c11 = m[1][1] * m[2][2] - m[2][1] * m[1][2];

    let c12 = m[2][0] * m[3][3] - m[3][0] * m[2][3];
    let c14 = m[1][0] * m[3][3] - m[3][0] * m[1][3];
    let c15 = m[1][0] * m[2][3] - m[2][0] * m[1][3];

    let c16 = m[2][0] * m[3][2] - m[3][0] * m[2][2];
    let c18 = m[1][0] * m[3][2] - m[3][0] * m[1][2];
    let c19 = m[1][0] * m[2][2] - m[2][0] * m[1][2];

    let c20 = m[2][0] * m[3][1] - m[3][0] * m[2][1];
    let c22 = m[1][0] * m[3][1] - m[3][0] * m[1][1];
    let c23 = m[1][0] * m[2][1] - m[2][0] * m[1][1];

    let fac0 = [c00, c00, c02, c03];
    let fac1 = [c04, c04, c06, c07];
    let fac2 = [c08, c08, c10, c11];
    let fac3 = [c12, c12, c14, c15];
    let fac4 = [c16, c16, c18, c19];
    let fac5 = [c20, c20, c22, c23];

    let vec0 = [m[1][0], m[0][0], m[0][0], m[0][0]];
    let vec1 = [m[1][1], m[0][1], m[0][1], m[0][1]];
    let vec2 = [m[1][2], m[0][2], m[0][2], m[0][2]];
    let vec3 = [m[1][3], m[0][3], m[0][3], m[0][3]];

    let sign_a = [1.0f32, -1.0, 1.0, -1.0];
    let sign_b = [-1.0f32, 1.0, -1.0, 1.0];

    let mut inv = [[0.0f32; 4]; 4];
    for i in 0..4 {
        inv[0][i] = (vec1[i] * fac0[i] - vec2[i] * fac1[i] + vec3[i] * fac2[i]) * sign_a[i];
        inv[1][i] = (vec0[i] * fac0[i] - vec2[i] * fac3[i] + vec3[i] * fac4[i]) * sign_b[i];
        inv[2][i] = (vec0[i] * fac1[i] - vec1[i] * fac3[i] + vec3[i] * fac5[i]) * sign_a[i];
        inv[3][i] = (vec0[i] * fac2[i] - vec1[i] * fac4[i] + vec2[i] * fac5[i]) * sign_b[i];
    }
    let det = m[0][0] * inv[0][0]
        + m[0][1] * inv[1][0]
        + m[0][2] * inv[2][0]
        + m[0][3] * inv[3][0];
    if !det.is_finite() || det.abs() < 1e-10 {
        return false;
    }
    let rcp = 1.0 / det;
    inv.iter()
        .all(|col| col.iter().all(|&v| (v * rcp).is_finite()))
}
