use crate::{
    Device, Error, Surface,
    program::window_trace::cuts::{FadeReport, Reads},
    readback::{ImageSamples, PixelRead, PixelSummary, color::ColorCopy},
    scene::{CapturedFsr, FsrCapture, diagnostic::FsrReads},
};
use ash::vk;
use std::sync::Arc;

#[derive(Default)]
pub struct ScenePixelSamples {
    grid: bool,
    hdr: Option<PixelRead>,
    canvas: Option<PixelRead>,
    pub(crate) fade: Option<Reads>,
    fsr: Option<FsrReads>,
}

impl ScenePixelSamples {
    pub fn with_grid(grid: bool) -> Self {
        Self {
            grid,
            ..Self::default()
        }
    }

    pub fn hdr(&mut self, sample: &ImageSamples) {
        self.hdr = Some(sample.readback());
    }

    pub fn canvas(&mut self, sample: &ImageSamples) {
        self.canvas = Some(sample.readback());
    }

    pub fn fsr(&mut self, capture: &FsrCapture) {
        self.fsr = Some(capture.reads());
    }
}

pub struct PresentPixelReport {
    pub hdr: Option<Result<PixelSummary, Error>>,
    pub canvas: Option<Result<PixelSummary, Error>>,
    pub window_source: Option<Result<PixelSummary, Error>>,
    pub fade: Option<FadeReport>,
    pub fsr: Option<CapturedFsr>,
}

impl Device {
    pub fn present_attachment(
        &mut self,
        renderer: &mut native_vk::GameRenderer,
        source: &Surface,
        crop: Option<[u32; 4]>,
        window: [u32; 2],
        overlay: Option<&native_vk::PresentOverlay>,
        spacing: std::time::Duration,
        mut scene_samples: Option<ScenePixelSamples>,
        publish: impl FnOnce(
            Result<native_vk::PresentOutcome<native_vk::PresentTimings>, native_vk::Error>,
            Option<PresentPixelReport>,
        ) -> Result<(), native_vk::Error>
        + Send
        + 'static,
    ) -> Result<crate::Submission, Error> {
        let image = &source.0;
        if !Arc::ptr_eq(self.context(), &image.ctx) {
            return Err(Error::WrongDevice);
        }
        let owner = &image.ctx.renderer;
        if image.info.samples != 1
            || image.info.kind != vk::ImageType::TYPE_2D
            || !image.info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || crate::texture::aspects(image.format) != vk::ImageAspectFlags::COLOR
        {
            return Err(Error::Invalid("invalid present attachment"));
        }
        let [x, y, w, h] = crop.unwrap_or([0, 0, image.extent.width, image.extent.height]);
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|v| v > image.extent.width)
            || y.checked_add(h).is_none_or(|v| v > image.extent.height)
        {
            return Err(Error::Invalid("present crop outside source"));
        }
        self.acquire_present_seed(source)?;
        // The retained renderer can submit the attachment copy without
        // passing through Device::enqueue.
        self.flush_graphics_wait()?;
        let dependency = self.present_fault_dependency();
        if let Some(scene) = &mut scene_samples
            && scene
                .fsr
                .as_ref()
                .is_some_and(|reads| !dependency.as_ref().is_some_and(|dep| reads.covered_by(dep)))
        {
            eprintln!(
                "FSR capture withheld: resolve copy not covered by this present's producer verdict"
            );
            scene.fsr = None;
        }
        let window_sample = scene_samples
            .as_ref()
            .filter(|scene| scene.grid)
            .map(|_| ImageSamples::new(self, source, Some([x, y, w, h])));
        let window_color = scene_samples
            .as_ref()
            .filter(|scene| scene.fsr.is_some())
            .map(|_| ColorCopy::new(self, source, Some([x, y, w, h])));
        let color_read = window_color
            .as_ref()
            .map(|copy| copy.as_ref().map(ColorCopy::read).map_err(Clone::clone));
        let window_read = window_sample.as_ref().map(|sample| {
            sample
                .as_ref()
                .map(ImageSamples::readback)
                .map_err(Clone::clone)
        });
        let retain_sample = window_sample
            .as_ref()
            .and_then(|sample| sample.as_ref().ok());
        let retain_color = window_color.as_ref().and_then(|copy| copy.as_ref().ok());
        let crop = vk::Rect2D {
            offset: vk::Offset2D {
                x: x as i32,
                y: y as i32,
            },
            extent: vk::Extent2D {
                width: w,
                height: h,
            },
        };
        unsafe {
            renderer.present_retained_attachment(
                owner,
                image.handle,
                (
                    source.clone(),
                    retain_sample.cloned(),
                    retain_color.cloned(),
                ),
                image.format,
                image.extent,
                crop,
                vk::Extent2D {
                    width: window[0],
                    height: window[1],
                },
                overlay,
                spacing,
                |command| {
                    if let Some(sample) = retain_sample {
                        sample.encode_present_copy(command);
                    }
                    if let Some(copy) = retain_color {
                        copy.encode_present_copy(command);
                    }
                },
                move || match dependency {
                    None => Ok(()),
                    Some(dep) => match dep.completed() {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(native_vk::Error::Dependency),
                        Err(error) => {
                            eprintln!("NVN present source verdict: {error}");
                            Err(native_vk::Error::Device)
                        }
                    },
                },
                move |outcome| {
                    let report = if outcome.is_ok() {
                        scene_samples.map(|scene| PresentPixelReport {
                            hdr: scene.hdr.map(PixelRead::summarize_completed),
                            canvas: scene.canvas.map(PixelRead::summarize_completed),
                            window_source: window_read
                                .map(|read| read.and_then(PixelRead::summarize_completed)),
                            fade: scene.fade.map(Reads::summarize_completed),
                            // Retained present waited on its handoff producer and
                            // checked the cumulative NVN fault verdict first.
                            fsr: scene
                                .fsr
                                .zip(color_read)
                                .map(|(fsr, window)| fsr.completed(window)),
                        })
                    } else {
                        None
                    };
                    publish(outcome, report)
                },
            )
        }
        .map_err(|e| Error::Loader(format!("GameRenderer present: {e:?}")))?;
        self.after_external_copy()
    }
}
