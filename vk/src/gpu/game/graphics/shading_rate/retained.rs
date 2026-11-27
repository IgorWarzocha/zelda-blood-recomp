//! Retain conversion descriptors and output storage through the recorded draw.
//! Re-executing the pass consumes the current source, not a CPU snapshot.
use super::{Allocation, Converter};
use crate::{Error, graphics::RetainedDevice};
use ash::vk;
use std::sync::Arc;

pub struct RateKernel {
    device: RetainedDevice,
    converter: Converter,
}
pub struct RatePass {
    kernel: Arc<RateKernel>,
    output: Option<Allocation>,
    set: vk::DescriptorSet,
    extent: vk::Extent2D,
    height: u32,
    flip_y: bool,
    rates: [u32; 16],
}
impl RateKernel {
    pub fn new(device: &RetainedDevice) -> Result<Arc<Self>, Error> {
        if device.caps.fragment_rates.is_none() {
            return Err(Error::Unsupported);
        }
        let mut converter = Converter::default();
        converter.prepare(
            device.device(),
            device.pipeline_cache(),
            device.compute_capture(None, "vk.shading_rate"),
        )?;
        Ok(Arc::new(Self {
            device: device.clone(),
            converter,
        }))
    }
    /// # Safety
    /// Source must be a sampled R8_UINT 2D view on this device, retained for
    /// the pass lifetime and made visible in GENERAL before every execution.
    pub unsafe fn prepare(
        self: &Arc<Self>,
        source: vk::ImageView,
        rates: [u32; 16],
        width: u32,
        height: u32,
        flip_y: bool,
    ) -> Result<RatePass, Error> {
        let texel = self
            .device
            .caps
            .fragment_rates
            .as_ref()
            .ok_or(Error::Unsupported)?
            .texel;
        if width == 0 || height == 0 || flip_y && height % 16 != 0 {
            return Err(Error::Unsupported);
        }
        let extent = vk::Extent2D {
            width: width.div_ceil(texel.width),
            height: height.div_ceil(texel.height),
        };
        let d = self.device.device();
        let output = Allocation::create(d, self.device.allocator(), extent, texel)?;
        let set = match self.converter.kernel().bind(d, &output, source) {
            Ok(s) => s,
            Err(e) => {
                output.destroy(d);
                return Err(e);
            }
        };
        Ok(RatePass {
            kernel: self.clone(),
            output: Some(output),
            set,
            extent,
            height,
            flip_y,
            rates,
        })
    }
}
impl RatePass {
    /// Exact private image allocation plus a bounded native descriptor/view reserve.
    pub fn retained_bytes(&self) -> u64 {
        self.output.as_ref().unwrap().bytes + 4096
    }

    pub fn attachment(&self) -> vk::RenderingFragmentShadingRateAttachmentInfoKHR<'static> {
        let out = self.output.as_ref().unwrap();
        vk::RenderingFragmentShadingRateAttachmentInfoKHR::default()
            .image_view(out.view)
            .image_layout(vk::ImageLayout::FRAGMENT_SHADING_RATE_ATTACHMENT_OPTIMAL_KHR)
            .shading_rate_attachment_texel_size(out.texel)
    }
    /// # Safety
    /// Outside rendering on this device, with this pass's conversion already
    /// recorded in this primary and neither source contents nor output changed
    /// since. Retain the pass and source through physical completion.
    pub unsafe fn order_reopen(&self, cmd: vk::CommandBuffer) {
        super::kernel::order_reopen(self.kernel.device.device(), cmd);
    }

    /// # Safety
    /// Caller orders source writes and records on the retained device queue
    /// outside rendering. Keep the pass and source through physical completion.
    pub unsafe fn record(&self, cmd: vk::CommandBuffer) {
        self.kernel.converter.kernel().record(
            self.kernel.device.device(),
            cmd,
            self.output.as_ref().unwrap(),
            self.set,
            self.rates,
            self.extent,
            self.flip_y,
            self.height,
        );
    }
}
impl Drop for RateKernel {
    fn drop(&mut self) {
        self.converter.destroy(self.device.device());
    }
}
impl Drop for RatePass {
    fn drop(&mut self) {
        if let Some(out) = self.output.take() {
            out.destroy(self.kernel.device.device());
        }
    }
}
