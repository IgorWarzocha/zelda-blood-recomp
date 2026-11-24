//! Small diagnostic copies, inserted at the real ordered read or writer.
use super::{DiagnosticReadback, Release};
use crate::{
    Device, Error, Recorder, Surface, TextureRegion,
    allocation::{Buffer, Span},
    commands::Op,
    region::TransferRegions,
};
use ash::vk;
use std::sync::Arc;

const SIDE: u64 = 5;
const SIZE: u64 = SIDE * SIDE * 4;

#[derive(Clone)]
pub struct ImageSamples(Arc<TransferRegions>);

#[derive(Debug)]
pub struct PixelSummary {
    pub format: vk::Format,
    /// First and last sample coordinates: [first_x, first_y, last_x, last_y].
    pub sample_corners: [u32; 4],
    pub sampled: u32,
    pub positive_rgb: u32,
    pub nonfinite_rgb: u32,
    /// Float for RGB11, normalized stored code values (not linear light) for UNORM/sRGB.
    pub max_rgb: f32,
}

pub(crate) struct PixelRead {
    stage: Arc<Buffer>,
    format: vk::Format,
    sample_corners: [u32; 4],
}

impl ImageSamples {
    pub fn new(device: &Device, image: &Surface, area: Option<[u32; 4]>) -> Result<Self, Error> {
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
                    | vk::Format::R8G8B8A8_UNORM
                    | vk::Format::R8G8B8A8_SRGB
                    | vk::Format::B8G8R8A8_UNORM
                    | vk::Format::B8G8R8A8_SRGB
                    | vk::Format::A2B10G10R10_UNORM_PACK32
                    | vk::Format::A2R10G10B10_UNORM_PACK32
            )
        {
            return Err(Error::Invalid("unsupported diagnostic pixel source"));
        }
        let [x, y, w, h] = area.unwrap_or([0, 0, info.extent[0], info.extent[1]]);
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|v| v > info.extent[0])
            || y.checked_add(h).is_none_or(|v| v > info.extent[1])
        {
            return Err(Error::Invalid("diagnostic pixel area outside source"));
        }
        let mut regions = Vec::with_capacity((SIDE * SIDE) as usize);
        for row in 0..SIDE {
            for col in 0..SIDE {
                let center = |n, dim| (((2 * n + 1) * u64::from(dim)) / (2 * SIDE)) as u32;
                let region = TextureRegion {
                    level: 0,
                    layer: 0,
                    offset: [x + center(col, w), y + center(row, h), 0],
                    extent: [1, 1, 1],
                    aspects: vk::ImageAspectFlags::COLOR,
                };
                regions.push(
                    region
                        .prepare(image)?
                        .copy
                        .buffer_offset((row * SIDE + col) * 4),
                );
            }
        }
        Ok(Self(Arc::new(TransferRegions {
            image: image.clone(),
            buffer: Span {
                buffer: Buffer::readback(device.context(), SIZE)?,
                offset: 0,
                len: SIZE,
            },
            regions,
            ranges: Vec::new(),
            read: true,
        })))
    }

    pub(crate) fn encode_present_copy(&self, command: vk::CommandBuffer) {
        self.0.record(command);
        super::host_visibility(&self.0.image.0.ctx, command, &self.0.buffer);
    }

    pub(crate) fn readback(&self) -> PixelRead {
        let first = self.0.regions.first().unwrap().image_offset;
        let last = self.0.regions.last().unwrap().image_offset;
        PixelRead {
            stage: self.0.buffer.buffer.clone(),
            format: self.0.image.0.format,
            sample_corners: [first.x as u32, first.y as u32, last.x as u32, last.y as u32],
        }
    }
}

impl PixelRead {
    // Only the retained-present callback after exact handoff completion and
    // the cumulative producer fault check can publish these bytes.
    pub(crate) fn summarize_completed(self) -> Result<PixelSummary, Error> {
        let stage = self.stage;
        let mapped = DiagnosticReadback {
            data: stage.map_readback()?,
            stage,
        };
        let format = self.format;
        let mut positive_rgb = 0;
        let mut nonfinite_rgb = 0;
        let mut max_rgb = 0.0f32;
        for pixel in mapped.bytes().chunks_exact(4) {
            let peak = rgb(format, pixel.try_into().unwrap());
            positive_rgb += u32::from(peak.iter().any(|v| v.is_finite() && *v > 0.0));
            nonfinite_rgb += u32::from(peak.iter().any(|v| !v.is_finite()));
            for value in peak.into_iter().filter(|v| v.is_finite()) {
                max_rgb = max_rgb.max(value);
            }
        }
        Ok(PixelSummary {
            format,
            sample_corners: self.sample_corners,
            sampled: (SIDE * SIDE) as u32,
            positive_rgb,
            nonfinite_rgb,
            max_rgb,
        })
    }
}

impl Recorder<'_> {
    pub fn record_image_samples(&mut self, samples: &ImageSamples) -> Result<(), Error> {
        record_copy(self, &samples.0)
    }
}

pub(super) fn record_copy(
    recorder: &mut Recorder<'_>,
    copy: &TransferRegions,
) -> Result<(), Error> {
    if !Arc::ptr_eq(recorder.ctx, &copy.image.0.ctx) {
        return Err(Error::WrongDevice);
    }
    recorder.ops.push(Op::Regions(TransferRegions {
        image: copy.image.clone(),
        buffer: copy.buffer.clone(),
        regions: copy.regions.clone(),
        ranges: copy.ranges.clone(),
        read: true,
    }));
    recorder
        .ops
        .push(Op::HostRead(Release::Diagnostic(copy.buffer.clone())));
    Ok(())
}

fn rgb(format: vk::Format, bytes: [u8; 4]) -> [f32; 3] {
    let word = u32::from_le_bytes(bytes);
    match format {
        vk::Format::B10G11R11_UFLOAT_PACK32 => [
            ufloat(word & 2047, 6),
            ufloat((word >> 11) & 2047, 6),
            ufloat(word >> 22, 5),
        ],
        vk::Format::A2B10G10R10_UNORM_PACK32 | vk::Format::A2R10G10B10_UNORM_PACK32 => {
            [0, 10, 20].map(|shift| ((word >> shift) & 1023) as f32 / 1023.0)
        }
        _ => [bytes[0], bytes[1], bytes[2]].map(|v| f32::from(v) / 255.0),
    }
}

fn ufloat(bits: u32, mantissa: u32) -> f32 {
    let exp = bits >> mantissa;
    let frac = bits & ((1 << mantissa) - 1);
    match exp {
        0 => frac as f32 * 2.0f32.powi(-14 - mantissa as i32),
        31 if frac == 0 => f32::INFINITY,
        31 => f32::NAN,
        _ => f32::from_bits(((exp + 112) << 23) | (frac << (23 - mantissa))),
    }
}
