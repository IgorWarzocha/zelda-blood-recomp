//! Native-format color copies for a single ordered FSR diagnostic.
use super::{DiagnosticReadback, host_visibility};
use crate::{
    Device, Error, Recorder, Surface, TextureRegion,
    allocation::{Buffer, Span},
    region::TransferRegions,
};
use ash::vk;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct ColorCopy(Arc<TransferRegions>);

pub(crate) struct ColorRead {
    stage: Arc<Buffer>,
    format: vk::Format,
    area: [u32; 4],
}

/// Created only after physical completion and the source's fault verdict.
pub struct CapturedColor(ColorRead);

impl ColorCopy {
    pub(crate) fn new(
        device: &Device,
        image: &Surface,
        area: Option<[u32; 4]>,
    ) -> Result<Self, Error> {
        let info = image.0.info;
        if !Arc::ptr_eq(device.context(), &image.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if image.0.astc.is_some()
            || info.kind != vk::ImageType::TYPE_2D
            || info.samples != 1
            || !info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || !matches!(
                image.0.format,
                vk::Format::B10G11R11_UFLOAT_PACK32
                    | vk::Format::R16G16B16A16_SFLOAT
                    | vk::Format::R8G8B8A8_UNORM
                    | vk::Format::R8G8B8A8_SRGB
                    | vk::Format::B8G8R8A8_UNORM
                    | vk::Format::B8G8R8A8_SRGB
                    | vk::Format::A2B10G10R10_UNORM_PACK32
                    | vk::Format::A2R10G10B10_UNORM_PACK32
            )
        {
            return Err(Error::Invalid("unsupported FSR capture color source"));
        }
        let [x, y, width, height] = area.unwrap_or([0, 0, info.extent[0], info.extent[1]]);
        let region = TextureRegion {
            level: 0,
            layer: 0,
            offset: [x, y, 0],
            extent: [width, height, 1],
            aspects: vk::ImageAspectFlags::COLOR,
        }
        .prepare(image)?;
        Ok(Self(Arc::new(TransferRegions {
            image: image.clone(),
            buffer: Span {
                buffer: Buffer::readback(device.context(), region.size)?,
                offset: 0,
                len: region.size,
            },
            regions: vec![region.copy],
            ranges: Vec::new(),
            read: true,
        })))
    }

    pub(crate) fn record(&self, recorder: &mut Recorder<'_>) -> Result<(), Error> {
        super::pixels::record_copy(recorder, &self.0)
    }

    pub(crate) fn encode_present_copy(&self, command: vk::CommandBuffer) {
        self.0.record(command);
        host_visibility(&self.0.image.0.ctx, command, &self.0.buffer);
    }

    pub(crate) fn read(&self) -> ColorRead {
        let copy = self.0.regions[0];
        ColorRead {
            stage: self.0.buffer.buffer.clone(),
            format: self.0.image.0.format,
            area: [
                copy.image_offset.x as u32,
                copy.image_offset.y as u32,
                copy.image_extent.width,
                copy.image_extent.height,
            ],
        }
    }
}

impl ColorRead {
    /// # Safety
    /// The exact recorded copy and HOST_READ release have completed and the
    /// cumulative producer verdict is good.
    pub(crate) unsafe fn completed(self) -> CapturedColor {
        CapturedColor(self)
    }
}

impl CapturedColor {
    pub fn format(&self) -> vk::Format {
        self.0.format
    }

    pub fn area(&self) -> [u32; 4] {
        self.0.area
    }

    /// Tightly packed native texels with no color-space conversion.
    pub fn with_bytes<T>(&self, consume: impl FnOnce(&[u8]) -> T) -> Result<T, Error> {
        let mapped = DiagnosticReadback::map(&self.0.stage)?;
        Ok(consume(mapped.bytes()))
    }
}
