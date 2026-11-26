//! Convert NV palette indices to a native KHR shading-rate attachment on GPU.
//! Palette images stay GPU-resident until their actual source generation changes.
mod attachment;
mod kernel;
pub mod palette;
mod pipeline;
pub(super) mod retained;

use super::{super::GameRenderer, DrawPacket};
use crate::Error;
use ash::vk;
use attachment::Attachment as Allocation;

#[derive(Clone, Copy)]
pub(super) struct Attachment {
    pub view: vk::ImageView,
    pub texel: vk::Extent2D,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    view: vk::ImageView,
    generation: u64,
    rates: [u32; 16],
    width: u32,
    height: u32,
    flip_y: bool,
}

#[derive(Default)]
pub(super) struct Converter {
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    descriptors: vk::DescriptorSetLayout,
    resident: std::collections::VecDeque<(Key, Allocation)>,
}
impl Converter {
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        for (_, allocation) in self.resident.drain(..) {
            allocation.destroy(device);
        }
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.descriptors, None);
        }
        *self = Self::default();
    }
}
impl GameRenderer {
    pub(super) fn prepare_shading_rate(
        &mut self,
        packet: &DrawPacket<'_>,
    ) -> Result<Option<Attachment>, Error> {
        let Some(mut rate) = packet.shading_rate else {
            return Ok(None);
        };
        let Some(caps) = self.logical.shading_rate.as_ref() else {
            return Err(Error::Unsupported);
        };
        let pipeline = self
            .graphics
            .pipelines
            .get(&packet.pipeline)
            .ok_or(Error::Missing)?;
        use crate::gpu::shading_rate::{combine, extent};
        let requested = rate.rates;
        for encoded in &mut rate.rates {
            *encoded = caps.refine_for(
                *encoded,
                pipeline.writes_sample_mask && !caps.shader_sample_mask,
                pipeline.samples,
            )?;
        }
        // Refinement applies to both factors of the already-exact NVN table.
        // MIN/MAX are monotone, but check native combinations explicitly: an
        // irregular device rate set need not be closed under these operators.
        for (attachment, guest_attachment) in rate.rates.into_iter().zip(requested) {
            for (primitive, guest_primitive) in pipeline
                .shading_rate
                .primitive_rates
                .into_iter()
                .zip(pipeline.guest_primitive_rates)
            {
                let native = extent(combine(
                    primitive,
                    attachment,
                    pipeline.shading_rate.combiner,
                ));
                let guest = extent(combine(
                    guest_primitive,
                    guest_attachment,
                    pipeline.shading_rate.combiner,
                ));
                if !caps.supports(native, pipeline.samples)
                    || native.width > guest.width
                    || native.height > guest.height
                {
                    eprintln!(
                        "vk.shading_rate_failure: native combination {native:?} is unsupported or not a refinement of {guest:?}"
                    );
                    return Err(Error::Unsupported);
                }
            }
        }
        let texel = caps.texel;
        let source = self.graphics.views.get(&rate.view).ok_or(Error::Missing)?;
        let image = self
            .graphics
            .images
            .get(&source.image)
            .ok_or(Error::Missing)?;
        if source.format != vk::Format::R8_UINT
            || source.layers != 1
            || source.depth_slice
            || !source.usage.contains(vk::ImageUsageFlags::SAMPLED)
            || !image.initialized(source)
        {
            eprintln!(
                "vk.shading_rate_failure: source must be an initialized single-layer R8_UINT sampled view"
            );
            return Err(Error::Unsupported);
        }
        let source_handle = source.handle;
        let source_generation = image.generation;
        let width = (packet.area.offset.x as u32)
            .checked_add(packet.area.extent.width)
            .ok_or(Error::Memory)?;
        let height = (packet.area.offset.y as u32)
            .checked_add(packet.area.extent.height)
            .ok_or(Error::Memory)?;
        if rate.flip_y && height % 16 != 0 {
            eprintln!(
                "vk.shading_rate_failure: lower-left height {height} crosses NV cells on the native grid"
            );
            return Err(Error::Unsupported);
        }
        let extent = vk::Extent2D {
            width: width.div_ceil(texel.width),
            height: height.div_ceil(texel.height),
        };
        let key = Key {
            view: source_handle,
            generation: source_generation,
            rates: rate.rates,
            width,
            height,
            flip_y: rate.flip_y,
        };
        if let Some(index) = self
            .graphics
            .shading_rate
            .resident
            .iter()
            .position(|(old, _)| *old == key)
        {
            let entry = self
                .graphics
                .shading_rate
                .resident
                .remove(index)
                .ok_or(Error::Phase)?;
            let bound = Attachment {
                view: entry.1.view,
                texel: entry.1.texel,
            };
            self.graphics.shading_rate.resident.push_back(entry);
            return Ok(Some(bound));
        }
        let device = self.logical.device.clone();
        self.graphics.shading_rate.prepare(
            &device,
            &self.logical.pipeline_cache,
            super::DeviceComputeCapture::new(
                self.logical.pipeline_capture.as_ref(),
                None,
                "vk.shading_rate",
            ),
        )?;
        let converter = &self.graphics.shading_rate;
        let kernel = converter.kernel();
        let attachment = Allocation::create(&device, &self.logical.allocator, extent, texel)?;
        let result = (|| {
            let set = kernel.bind(&device, &attachment, source_handle)?;
            let command = self.begin_graphics()?;
            let access =
                self.image_access(rate.view, vk::PipelineStageFlags2::COMPUTE_SHADER, false);
            self.order_accesses(command, vec![access]);
            kernel.record(
                &device,
                command,
                &attachment,
                set,
                rate.rates,
                extent,
                rate.flip_y,
                height,
            );
            self.finish_graphics()
        })();
        if let Err(error) = result {
            self.defer_release(move |device| attachment.destroy(device));
            return Err(error);
        }
        let bound = Attachment {
            view: attachment.view,
            texel: attachment.texel,
        };
        if self.graphics.shading_rate.resident.len() >= 32 {
            if let Some((_, old)) = self.graphics.shading_rate.resident.pop_front() {
                // The current prefix follows every previous draw using this
                // cached image. Queue completion, not LRU eviction, frees it.
                self.defer_release(move |device| old.destroy(device));
            }
        }
        self.graphics
            .shading_rate
            .resident
            .push_back((key, attachment));
        Ok(Some(bound))
    }
}
