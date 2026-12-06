use crate::{Device, Error, Surface};
use ash::vk;
use std::sync::Arc;

impl Device {
    pub fn present_attachment(
        &mut self,
        renderer: &mut native_vk::GameRenderer,
        source: &Surface,
        crop: Option<[u32; 4]>,
        window: [u32; 2],
        overlay: Option<&native_vk::PresentOverlay>,
        spacing: std::time::Duration,
        publish: impl FnOnce(
            Result<native_vk::PresentOutcome<native_vk::PresentTimings>, native_vk::Error>,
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
        // passing through Device::enqueue. Drain nvn-submit first so every
        // preceding graphics batch has been submitted to vkQueueSubmit2 and
        // `present_fault_dependency()` observes the latest shader verdict.
        self.flush_graphics_wait()?;
        self.flush_submit_lane()?;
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
                source.clone(),
                image.format,
                image.extent,
                crop,
                vk::Extent2D {
                    width: window[0],
                    height: window[1],
                },
                overlay,
                spacing,
                |_| {},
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
                publish,
            )
        }
        .map_err(|e| Error::Loader(format!("GameRenderer present: {e:?}")))?;
        self.after_external_copy()
    }
}
