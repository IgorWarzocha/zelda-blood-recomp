//! Renderer-owned transport for the startup screen, never a guest display.
use crate::graphics::{self as g, api as v};

// Renderer textures allocated for the game start at one.
const IMAGE: u64 = 0;

#[derive(Default)]
pub struct PreparationSurface {
    created: bool,
    last: Option<std::time::Instant>,
}

impl PreparationSurface {
    pub fn show<E>(
        &mut self,
        gpu: &mut crate::GameRenderer,
        [image_width, image_height]: [u32; 2],
        ready: bool,
        mut window: impl FnMut() -> Result<Option<[u32; 2]>, E>,
        pixels: impl FnOnce() -> Vec<u8>,
        renderer_error: impl Fn(crate::Error) -> E,
    ) -> Result<(), E> {
        // The SDL owner keeps processing input while a native compile blocks.
        // Check close/resize at every source or native-pipeline boundary.
        let Some([width, height]) = window()? else {
            return Ok(());
        };
        if width == 0 || height == 0 {
            return Ok(());
        }
        // One throttle for all concurrent producers, not one per changing label.
        if !ready
            && self
                .last
                .is_some_and(|last| last.elapsed() < std::time::Duration::from_millis(100))
        {
            return Ok(());
        }
        let first = !self.created;
        if first {
            gpu.create_texture(
                IMAGE,
                &g::TextureSpec {
                    format: v::Format::R8G8B8A8_UNORM,
                    extent: v::Extent3D {
                        width: image_width,
                        height: image_height,
                        depth: 1,
                    },
                    levels: 1,
                    layers: 1,
                    kind: v::ImageType::TYPE_2D,
                    view_kind: v::ImageViewType::TYPE_2D,
                    usage: v::ImageUsageFlags::TRANSFER_SRC | v::ImageUsageFlags::TRANSFER_DST,
                    view_formats: &[],
                },
            )
            .map_err(&renderer_error)?;
            self.created = true;
        }
        let pixels = pixels();
        gpu.upload_texture(
            IMAGE,
            &[g::TextureUpload {
                level: 0,
                layer: 0,
                offset: v::Offset3D::default(),
                extent: v::Extent3D {
                    width: image_width,
                    height: image_height,
                    depth: 1,
                },
                bytes: &pixels,
            }],
        )
        .map_err(&renderer_error)?;
        // WSI can return NOT_READY until the compositor maps the first window.
        // Retry that initial acquire while retaining bounded window cancellation.
        let attempts = if first { 30 } else { 1 };
        for attempt in 0..attempts {
            let outcome = gpu
                .present_guest(
                    IMAGE,
                    v::Rect2D::default().extent(v::Extent2D {
                        width: image_width,
                        height: image_height,
                    }),
                    v::Extent2D { width, height },
                )
                .map_err(&renderer_error)?;
            match outcome {
                crate::PresentOutcome::Displayed(()) => break,
                crate::PresentOutcome::NotDisplayed(reason) => {
                    if attempt + 1 == attempts {
                        eprintln!(
                            "nvn: preparation UI not displayed={reason:?}; native work readiness is independent of window availability"
                        );
                    } else {
                        window()?;
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
            }
        }
        self.last = Some(std::time::Instant::now());
        Ok(())
    }

    pub fn finish(self, gpu: &mut crate::GameRenderer) -> Result<(), crate::Error> {
        if self.created {
            gpu.destroy_texture(IMAGE)?;
        }
        Ok(())
    }
}
