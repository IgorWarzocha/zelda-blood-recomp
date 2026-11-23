use crate::{
    Device, Error, Surface,
    program::window_trace::cuts::{FadeReport, Reads},
    readback::{ImageSamples, PixelRead, PixelSummary},
};
use ash::vk;
use std::sync::Arc;

#[derive(Default)]
pub struct ScenePixelSamples {
    hdr: Option<PixelRead>,
    canvas: Option<PixelRead>,
    pub(crate) fade: Option<Reads>,
}

impl ScenePixelSamples {
    pub fn hdr(&mut self, sample: &ImageSamples) {
        self.hdr = Some(sample.readback());
    }

    pub fn canvas(&mut self, sample: &ImageSamples) {
        self.canvas = Some(sample.readback());
    }
}

pub struct PresentPixelReport {
    pub hdr: Option<Result<PixelSummary, Error>>,
    pub canvas: Option<Result<PixelSummary, Error>>,
    pub window_source: Result<PixelSummary, Error>,
    pub fade: Option<FadeReport>,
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
        scene_samples: Option<ScenePixelSamples>,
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
        let window_sample = scene_samples
            .as_ref()
            .map(|_| ImageSamples::new(self, source, Some([x, y, w, h])));
        let window_read = window_sample.as_ref().map(|sample| {
            sample
                .as_ref()
                .map(ImageSamples::readback)
                .map_err(Clone::clone)
        });
        let retain_sample = window_sample
            .as_ref()
            .and_then(|sample| sample.as_ref().ok());
        let dependency = self.present_fault_dependency();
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
                (source.clone(), retain_sample.cloned()),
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
                        scene_samples
                            .zip(window_read)
                            .map(|(scene, window)| PresentPixelReport {
                                hdr: scene.hdr.map(PixelRead::summarize_completed),
                                canvas: scene.canvas.map(PixelRead::summarize_completed),
                                window_source: window.and_then(PixelRead::summarize_completed),
                                fade: scene.fade.map(Reads::summarize_completed),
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
