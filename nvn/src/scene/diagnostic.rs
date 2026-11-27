//! One live scene's input, temporal controls, and reconstructed output.
use super::{
    SceneFrame,
    timing::{FsrTiming, Timing},
};
use crate::{
    Device, Error, Recorder,
    allocation::{Buffer, Span},
    readback::{
        DiagnosticReadback,
        color::{CapturedColor, ColorCopy, ColorRead},
    },
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

pub struct FsrCapture {
    frame: SceneFrame,
    hdr: ColorCopy,
    upscaled: ColorCopy,
    resolve: Arc<ResolveCapture>,
}

pub(super) struct ResolveCapture {
    pub(super) temporal: Span,
    pub(super) motion: Span,
    pub(super) timing: Option<Timing>,
    pub(super) submitted: AtomicU64,
}

pub(crate) struct FsrReads {
    hdr: ColorRead,
    upscaled: ColorRead,
    resolve: Arc<ResolveCapture>,
    camera: Option<(u64, [u32; 7])>,
}

pub struct CapturedFsr {
    pub hdr: CapturedColor,
    pub upscaled: CapturedColor,
    /// The retained guest window crop, before WSI scaling/overlay.
    pub window: Result<CapturedColor, Error>,
    /// Verified origin submission and the validated SDK camera words it supplied.
    pub camera: Option<(u64, [u32; 7])>,
    resolve: Arc<ResolveCapture>,
}

#[derive(Debug)]
pub struct CapturedTemporal {
    pub jitter: [f32; 2],
    pub previous_effective_jitter: [f32; 2],
    pub gpu_reset: bool,
}

impl FsrCapture {
    pub fn new(device: &Device, frame: &SceneFrame, origin_camera: bool) -> Result<Self, Error> {
        if !frame.0.owner.capture_color {
            return Err(Error::Invalid(
                "scene capture was not enabled at allocation",
            ));
        }
        let hdr = ColorCopy::new(device, frame.original_hdr(), None)?;
        let upscaled = ColorCopy::new(device, frame.sampled_output().surface(), None)?;
        let staging = |len| {
            Ok::<_, Error>(Span {
                buffer: Buffer::readback(device.context(), len)?,
                offset: 0,
                len,
            })
        };
        let [width, height] = frame.input_extent();
        let temporal = staging(if origin_camera {
            native_vk::scene::ORIGIN_CAMERA_CAPTURE_BYTES
        } else {
            native_vk::scene::TEMPORAL_CAPTURE_BYTES
        })?;
        let motion = staging(u64::from(width) * u64::from(height) * 16)?;
        let timing = Timing::new(device.context())
            .inspect_err(|err| {
                eprintln!("FSR capture timestamps unavailable: {err}");
            })
            .ok();
        Ok(Self {
            frame: frame.clone(),
            hdr,
            upscaled,
            resolve: Arc::new(ResolveCapture {
                temporal,
                motion,
                timing,
                submitted: AtomicU64::new(0),
            }),
        })
    }

    pub fn reconstruct(&self, recorder: &mut Recorder<'_>) -> Result<(), Error> {
        self.hdr.record(recorder)?;
        recorder.reconstruct_scene_observed(&self.frame, Some(self.resolve.clone()))?;
        self.upscaled.record(recorder)
    }

    pub(crate) fn reads(&self) -> FsrReads {
        let state = self.frame.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let camera = state
            .accepted_capture
            .as_ref()
            .zip(state.camera)
            .map(|(receipt, packet)| (receipt.value(), packet.packet_words()));
        FsrReads {
            hdr: self.hdr.read(),
            upscaled: self.upscaled.read(),
            resolve: self.resolve.clone(),
            camera,
        }
    }
}

impl FsrReads {
    pub(crate) fn covered_by(&self, receipt: &crate::Submission) -> bool {
        let value = self.resolve.submitted.load(Ordering::Acquire);
        value != 0
            && value <= receipt.value()
            && Arc::ptr_eq(&self.resolve.temporal.buffer.ctx, &receipt.timeline.ctx)
    }

    /// # Safety
    /// All copies and host releases must be covered by the fault-validated
    /// retained-present handoff for this scene, not merely enqueued.
    pub(crate) unsafe fn completed(self, window: Result<ColorRead, Error>) -> CapturedFsr {
        CapturedFsr {
            hdr: unsafe { self.hdr.completed() },
            upscaled: unsafe { self.upscaled.completed() },
            window: window.map(|read| unsafe { read.completed() }),
            camera: self.camera,
            resolve: self.resolve,
        }
    }
}

impl CapturedFsr {
    pub fn with_origin_camera<T>(&self, consume: impl FnOnce(&[u8]) -> T) -> Result<T, Error> {
        let mapped = DiagnosticReadback::map(&self.resolve.temporal.buffer)?;
        let camera = mapped
            .bytes()
            .get(native_vk::scene::TEMPORAL_CAPTURE_BYTES as usize..)
            .filter(|bytes| bytes.len() == native_vk::scene::CAMERA_BYTES as usize)
            .ok_or(Error::Invalid("origin camera not captured"))?;
        Ok(consume(camera))
    }

    pub fn temporal(&self) -> Result<CapturedTemporal, Error> {
        let mapped = DiagnosticReadback::map(&self.resolve.temporal.buffer)?;
        let bytes = mapped.bytes();
        let word = |n: usize| u32::from_le_bytes(bytes[n * 4..][..4].try_into().unwrap());
        let float = |n| f32::from_bits(word(n));
        let jitter = [float(0), float(1)];
        Ok(CapturedTemporal {
            jitter,
            previous_effective_jitter: [jitter[0] + float(4), jitter[1] + float(5)],
            gpu_reset: word(2) != 0,
        })
    }

    pub fn timing(&self) -> Result<FsrTiming, Error> {
        self.resolve
            .timing
            .as_ref()
            .ok_or(Error::Invalid("no scene timestamp pool"))?
            .results_completed()
    }

    /// Packed RG16F motion, RGBA16F flow, and original D32 at the input extent.
    pub fn with_motion<T>(
        &self,
        consume: impl FnOnce(&[u8], &[u8], &[u8]) -> T,
    ) -> Result<T, Error> {
        let mapped = DiagnosticReadback::map(&self.resolve.motion.buffer)?;
        let bytes = mapped.bytes();
        let block = bytes.len() / 4;
        let (motion, rest) = bytes.split_at(block);
        let (flow, depth) = rest.split_at(block * 2);
        Ok(consume(motion, flow, depth))
    }
}
