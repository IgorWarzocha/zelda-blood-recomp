use super::memory::u64_at;
use super::{Error, Outcome, Runtime};
use crate::record::{AttachedTexture, TextureSerial};
use std::sync::atomic::{AtomicU8, Ordering};
mod deferred;
mod matching;

pub use vk::{PresentOverlay, PresentTimings};
pub type BeforePresent = fn() -> Result<Option<PresentOverlay>, String>;
pub type AfterPresent = fn(PresentTimings) -> Result<(), String>;

#[derive(Clone, Copy)]
pub(super) struct Presentation {
    pub(super) texture: AttachedTexture,
    pub(super) window: u64,
    crop: [i32; 4],
    extent: Option<[u32; 2]>,
    pub(super) retained: Option<deferred::Retained>,
}

/// Queue acceptance is retained until the independent completion worker proves
/// physical work and required canonical visibility. It is not scanout timing.
#[derive(Clone, Copy)]
pub(super) struct Pending {
    window: u64,
    serial: u64,
    crop: [i32; 4],
    extent: Option<[u32; 2]>,
    outcome: vk::PresentOutcome<vk::PresentTimings>,
    replay_ns: u64,
    after: Option<AfterPresent>,
}
impl Pending {
    pub(super) fn with_completion_wait(mut self, nanoseconds: u64) -> Self {
        if let vk::PresentOutcome::Displayed(timings) = &mut self.outcome {
            timings.gpu_ns = nanoseconds;
        }
        self
    }

    pub(super) fn apply(self, runtime: &mut Runtime) -> Result<(), Error> {
        runtime.publish_present(self, None, false, None, None)
    }
}

impl Runtime {
    pub fn set_present_hooks(&mut self, before: BeforePresent, after: AfterPresent) {
        self.present_hooks = Some((before, after));
    }

    pub(super) fn present(&mut self, cpu: &cpu::Cpu) -> Result<Outcome, Error> {
        let queue = cpu.x[0];
        self.device_modes(queue)?;
        let window = cpu.x[1];
        let index = usize::try_from(cpu.x[2] as i32).map_err(|_| Error::Argument)?;
        let bytes = self.read(window, 160)?;
        let count = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        if &bytes[..4] != b"WIND" || index >= count || count > 4 {
            return Err(Error::Object(window));
        }
        let serial = self.texture_serial(u64_at(&bytes, 48 + index * 8))?;
        let attached = AttachedTexture {
            serial: TextureSerial::new(serial),
            view: None,
        };
        let mut crop = [0; 4];
        for (crop, bytes) in crop.iter_mut().zip(bytes[32..48].chunks_exact(4)) {
            *crop = i32::from_le_bytes(bytes.try_into().unwrap());
        }
        self.enqueue_present(
            queue,
            Presentation {
                texture: attached,
                window,
                crop,
                extent: self.window_extent,
                retained: None,
            },
        )?;
        Ok(Outcome::Done)
    }

    pub(super) fn perform_present(
        &mut self,
        queue: u64,
        present: &mut Presentation,
    ) -> Result<super::ReplayProgress, Error> {
        let Presentation {
            texture: attached,
            window,
            crop,
            extent,
            ..
        } = *present;
        let serial = attached.serial.value();
        let bytes = self.read(window, 160)?;
        if &bytes[..4] != b"WIND" {
            return Err(Error::Object(window));
        }
        if let Some(progress) = self
            .prepare_queued_present(queue, present)
            .map_err(|error| {
                error.context(format!("prepare present source texture_serial={serial}"))
            })?
        {
            return Ok(progress);
        }
        let overlay = match self.present_hooks {
            Some((before, _)) => before().map_err(Error::PresentHook)?,
            None => None,
        };
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let previous_extent = std::mem::replace(&mut self.window_extent, extent);
        let retained = present.retained;
        let result = match retained {
            Some(retained) => renderer.present_retained_source(
                retained.source,
                retained.timing_valid,
                overlay.as_ref(),
            ),
            None => renderer.present(self, attached, crop, overlay.as_ref()),
        };
        let retired = if result.is_ok() {
            match retained {
                Some(retained) => renderer.retire_present_source(retained.source),
                None => Ok(()),
            }
        } else {
            Ok(())
        };
        self.window_extent = previous_extent;
        self.renderer = Some(renderer);
        let (outcome, source) = result.map_err(|error| {
            error.context(format!(
                "present window={window:#x}, texture_serial={serial}, completed_frames={}, crop={crop:?}, extent={extent:?}",
                u64_at(&bytes, 80)
            ))
        })?;
        retired?;
        present.retained = None;
        // Select before waiting: an armed diagnostic is not itself a GPU
        // consumer. Ordinals advance once for each real resolved source.
        let host_displayed = matches!(&outcome, vk::PresentOutcome::Displayed(_));
        let ordinal = u64_at(&bytes, 80)
            .checked_add(u64::from(host_displayed))
            .ok_or(Error::Argument)?;
        let mut capture = self.frame_dump.as_mut().map_or(Ok(false), |dump| {
            dump.observe_source(ordinal, host_displayed)
        })?;
        let mut captured_producer = None;
        if capture
            && self
                .frame_dump
                .as_ref()
                .is_some_and(|dump| dump.requires_producer())
        {
            let renderer = self.renderer.as_ref().ok_or(Error::Argument)?;
            capture = renderer.visual_capture_recorded();
            if capture {
                let producer = renderer.capture_source_provenance(self, &source, true)?;
                capture = producer.matches_physical_capture(renderer);
                if capture {
                    captured_producer = Some(producer);
                }
            }
        }
        let mut captured_image = None;
        if capture
            && self
                .frame_dump
                .as_ref()
                .is_some_and(|dump| dump.white_match.is_some())
        {
            captured_image = self.match_white_source(&source)?;
            capture = captured_image.is_some();
        }
        let pending = Pending {
            window,
            serial,
            crop,
            extent,
            outcome,
            replay_ns: retained
                .map_or_else(|| std::mem::take(&mut self.replay_ns), |p| p.replay_ns),
            after: self.present_hooks.map(|(_, after)| after),
        };
        if !capture {
            self.asynchronous.present_result = Some(pending);
            return Ok(super::ReplayProgress::Complete);
        }
        // Exact source capture is opt-in and must precede reuse of this image.
        // Its synchronous readback does not impose a normal present wait.
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let completed = renderer.complete_gpu_prefix(self);
        self.renderer = Some(renderer);
        completed?;
        self.publish_present(
            pending,
            Some(source),
            true,
            captured_image,
            captured_producer,
        )?;
        Ok(super::ReplayProgress::Complete)
    }

    fn publish_present(
        &mut self,
        pending: Pending,
        source: Option<super::frame_dump::Source>,
        capture: bool,
        captured_image: Option<vk::graphics::RgbaImage>,
        captured_producer: Option<super::frame_dump::CaptureProducer>,
    ) -> Result<(), Error> {
        let Pending {
            window,
            serial,
            crop,
            extent,
            outcome,
            replay_ns,
            after,
        } = pending;
        let bytes = self.read(window, 160)?;
        if &bytes[..4] != b"WIND" {
            return Err(Error::Object(window));
        }
        let completed_frames = u64_at(&bytes, 80);
        let (frame, host_displayed) = match outcome {
            vk::PresentOutcome::Displayed(mut timings) => {
                timings.replay_ns = replay_ns;
                let frame = completed_frames.checked_add(1).ok_or(Error::Argument)?;
                platform::frame_trace::event(
                    "present_publication",
                    format_args!(
                        "window={window} frame={frame} source={serial} ticket={:?} acquire_ns={} present_ns={} completion_wait_ns={} replay_ns={replay_ns} gpu_envelope_ns={:?}",
                        self.canonical_source_ticket,
                        timings.acquire_ns,
                        timings.present_ns,
                        timings.gpu_ns,
                        timings.gpu_frame_ns
                    ),
                );
                self.write(
                    window.checked_add(80).ok_or(Error::Argument)?,
                    &frame.to_le_bytes(),
                )?;
                if frame == 1 {
                    eprintln!(
                        "nvn: first guest image successfully presented, texture_serial={serial}, window={window:#x}"
                    );
                }
                if let Some(after) = after {
                    after(timings).map_err(Error::PresentHook)?;
                }
                (frame, true)
            }
            vk::PresentOutcome::NotDisplayed(reason) => {
                // Prior guest commands and texture resolution really completed.
                // Retire this FIFO presentation job, not a physical display:
                // no frame count, AfterPresent hook, or successful-frame dump.
                // Report each availability reason once per process, not once
                // per real GPU source while the compositor withholds images.
                static REPORTED_UNAVAILABLE: AtomicU8 = AtomicU8::new(0);
                let bit = match reason {
                    vk::PresentUnavailable::Timeout => 1,
                    vk::PresentUnavailable::NotReady => 2,
                    vk::PresentUnavailable::OutOfDate => 4,
                    vk::PresentUnavailable::SurfaceUnavailable => 8,
                };
                if REPORTED_UNAVAILABLE.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                    eprintln!(
                        "nvn: host image not displayed: {reason:?}, window={window:#x}, texture_serial={serial}, completed_frames={completed_frames}, crop={crop:?}, extent={extent:?} (first occurrence)"
                    );
                }
                (completed_frames, false)
            }
        };
        super::replay::phase_profile::observe_present(
            window,
            frame,
            serial,
            host_displayed,
            self.canonical_source_ticket,
        );
        // Source capture is explicitly opt-in. Its ordinal and metadata are
        // separate from successful physical presentation; no renderer fallback.
        if capture {
            let source = source.ok_or_else(|| {
                Error::FrameDump("exact source missing at present capture".into())
            })?;
            let inputs = self.frame_dump.as_ref().is_some_and(|dump| dump.inputs);
            let mut producer = match captured_producer {
                Some(producer) => producer,
                None => self
                    .renderer
                    .as_ref()
                    .ok_or_else(|| Error::FrameDump("presentation renderer is not open".into()))?
                    .capture_source_provenance(self, &source, inputs)?,
            };
            if inputs {
                producer.capture_inputs(self.renderer.as_mut().ok_or(Error::Argument)?);
            }
            let image = match captured_image {
                Some(image) => image,
                None => self
                    .renderer
                    .as_mut()
                    .ok_or_else(|| Error::FrameDump("presentation renderer is not open".into()))?
                    .capture_source(&source)?,
            };
            self.frame_dump
                .as_mut()
                .ok_or_else(|| Error::FrameDump("frame capture configuration disappeared".into()))?
                .write(frame, host_displayed, window, source, &image, &producer)?;
        }
        Ok(())
    }
}
