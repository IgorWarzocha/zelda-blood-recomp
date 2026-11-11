use super::super::frame_dump::Source;
use super::{Error, Executor, Runtime};
use crate::record::AttachedTexture;
use vk::graphics::api as v;

impl Executor {
    pub(in super::super) fn present(
        &mut self,
        runtime: &Runtime,
        texture: AttachedTexture,
        crop: [i32; 4],
        overlay: Option<&vk::PresentOverlay>,
    ) -> Result<(vk::PresentOutcome<vk::PresentTimings>, Source), Error> {
        if self.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        self.begin_source_observation(runtime);
        self.operation_textures.clear();
        self.texture_view(runtime, texture, false)?;
        let image = self
            .textures
            .get(&texture.serial.value())
            .ok_or(Error::Object(texture.serial.value()))?
            .id;
        let desc = runtime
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
        let extent = runtime
            .window_extent
            .map_or(crop.extent, |[width, height]| v::Extent2D { width, height });
        self.gpu
            .present_guest_overlay(image, crop, extent, overlay)
            .map(|outcome| {
                outcome.map(|mut timings| {
                    timings.native_pipelines = Some([
                        self.installed.len() as u64,
                        self.graphics_pipelines.len() as u64,
                    ]);
                    timings.preparation_capture_only = self.preparation_capture_only;
                    timings
                })
            })
            .map_err(Error::Renderer)
            .map(|outcome| {
                (
                    outcome,
                    Source {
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
                    },
                )
            })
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
}
