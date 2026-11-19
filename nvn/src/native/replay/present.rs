use super::super::frame_dump::Source;
use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::record::AttachedTexture;
use vk::graphics::api as v;

impl Executor {
    /// Resolve the canonical consumer before hooks or host presentation. Like a
    /// command cursor, this phase can seal a prefix and resume after completion.
    pub(in crate::native) fn prepare_present_source(
        &mut self,
        runtime: &DeviceSession,
        queue: u64,
        texture: AttachedTexture,
    ) -> Result<Option<super::ReplayProgress>, Error> {
        if self.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if !self.admit_bridge_scratch(queue)? {
            return Ok(Some(super::ReplayProgress::Yielded(
                "bridge-scratch-retirement",
            )));
        }
        self.producer_command = None;
        self.producer_compute_key = None;
        self.producer_native_sources.clear();
        self.producer_native_pipeline = None;
        self.begin_source_observation(runtime);
        self.clear_operation_textures();
        match self.texture_view(runtime, texture, false) {
            Ok(_) => Ok(None),
            Err(error) => match error.replay_dependency() {
                Some(epoch) => {
                    let progress = if let Some(reason) = self.recording_budget_yield.take() {
                        super::ReplayProgress::Yielded(reason)
                    } else {
                        super::ReplayProgress::Blocked(epoch, "present-canonical-dependency")
                    };
                    static SUSPENSIONS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let n = SUSPENSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if n.is_power_of_two() {
                        eprintln!(
                            "nvn: present source suspended count={n} texture_serial={} progress={progress:?}; prefix submission/completion required, no host presentation attempted",
                            texture.serial.value()
                        );
                    }
                    Ok(Some(progress))
                }
                None => Err(error),
            },
        }
    }

    pub(in super::super) fn present(
        &mut self,
        runtime: &DeviceSession,
        texture: AttachedTexture,
        crop: [i32; 4],
        overlay: Option<&vk::PresentOverlay>,
    ) -> Result<(vk::PresentOutcome<vk::PresentTimings>, Source), Error> {
        let source = self.present_source(runtime, texture, crop, runtime.window_extent)?;
        self.display_present_source(source, overlay, false)
    }

    pub(in crate::native) fn capture_present_source(
        &mut self,
        runtime: &DeviceSession,
        texture: AttachedTexture,
        crop: [i32; 4],
        extent: Option<[u32; 2]>,
    ) -> Result<(Source, bool), Error> {
        let mut source = self.present_source(runtime, texture, crop, extent)?;
        let image = self.id()?;
        let timing_valid = self
            .gpu
            .capture_present_source(source.image, image)
            .map_err(Error::Renderer)?;
        source.image = image;
        Ok((source, timing_valid))
    }

    pub(in crate::native) fn present_retained_source(
        &mut self,
        source: Source,
        timing_valid: bool,
        overlay: Option<&vk::PresentOverlay>,
    ) -> Result<(vk::PresentOutcome<vk::PresentTimings>, Source), Error> {
        self.display_present_source(source, overlay, true)
            .map(|(outcome, source)| {
                (
                    outcome.map(|mut timings| {
                        if !timing_valid {
                            timings.gpu_frame_ns = None;
                        }
                        timings
                    }),
                    source,
                )
            })
    }

    fn present_source(
        &self,
        runtime: &DeviceSession,
        texture: AttachedTexture,
        crop: [i32; 4],
        extent: Option<[u32; 2]>,
    ) -> Result<Source, Error> {
        if self.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // prepare_present_source has resolved this exact image in this loan.
        // No resumable canonical consumers may run after host side effects.
        let image = self
            .memory
            .images
            .get(&texture.serial.value())
            .ok_or(Error::Object(texture.serial.value()))?
            .id;
        let desc = runtime
            .shared
            .textures
            .get(&texture.serial.value())
            .ok_or(Error::Object(texture.serial.value()))?
            .desc;
        let [x, y, width, height] = crop;
        let crop = v::Rect2D {
            offset: v::Offset2D { x, y },
            extent: v::Extent2D {
                width: if width > 0 { width as u32 } else { desc.width },
                height: if height > 0 {
                    height as u32
                } else {
                    desc.height
                },
            },
        };
        let extent = extent.map_or(crop.extent, |[width, height]| v::Extent2D { width, height });
        Ok(Source {
            image,
            serial: texture.serial.value(),
            native_format: desc.format,
            crop: [
                crop.offset.x,
                crop.offset.y,
                crop.extent.width as i32,
                crop.extent.height as i32,
            ],
            host_extent: [extent.width, extent.height],
        })
    }

    fn display_present_source(
        &mut self,
        source: Source,
        overlay: Option<&vk::PresentOverlay>,
        retained: bool,
    ) -> Result<(vk::PresentOutcome<vk::PresentTimings>, Source), Error> {
        if self.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let [x, y, width, height] = source.crop;
        let crop = v::Rect2D {
            offset: v::Offset2D { x, y },
            extent: v::Extent2D {
                width: width as u32,
                height: height as u32,
            },
        };
        let [width, height] = source.host_extent;
        let extent = v::Extent2D { width, height };
        let result = if retained {
            // This private copy has passed its guest fault/completion boundary.
            // Transfer its owner instead of copying it again for host redraws.
            self.gpu
                .present_owned_retained_overlay(source.image, crop, extent, overlay)
        } else {
            self.gpu
                .present_guest_overlay(source.image, crop, extent, overlay)
        };
        result
            .map(|outcome| {
                outcome.map(|mut timings| {
                    timings.native_pipelines = Some([
                        self.native_pipeline_counts[0],
                        self.native_pipeline_counts[1],
                    ]);
                    timings.preparation_capture_only = self.preparation_capture_only;
                    timings
                })
            })
            .map_err(Error::Renderer)
            .map(|outcome| (outcome, source))
    }

    /// No texture resolution/upload here: this reads the exact image that the
    /// completed presentation job resolved, whether or not the host displayed
    /// it, while the host still holds its runtime lock.
    pub(in crate::native) fn capture_source(
        &mut self,
        source: &Source,
    ) -> Result<vk::graphics::RgbaImage, Error> {
        self.gpu
            .download_rgba8(source.image)
            .map_err(Error::Renderer)
            .map_err(|error| {
                error.context(format!(
                    "RGBA frame capture GPU image {}, texture serial {}",
                    source.image, source.serial
                ))
            })
    }

    pub(in crate::native) fn capture_source_grid(
        &mut self,
        runtime: &DeviceSession,
        source: &Source,
    ) -> Result<(Vec<u8>, [u32; 2]), Error> {
        self.finish_replay_recording()?;
        if let Some(token) = self.gpu.submitted() {
            let completed = self.gpu.wait_submitted(token).map_err(Error::Renderer)?;
            self.validate_storage_faults(runtime, &completed)?;
        }
        self.gpu
            .download_rgba8_grid(source.image, source.crop)
            .map_err(Error::Renderer)
    }
}
