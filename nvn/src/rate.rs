//! A retained conversion plan holds both views, not a claim about mutable source pixels.
use crate::{Device, Error, Preparation, TextureView, texture::RetainedView};
use ash::vk;
use native_vk::graphics::{RateKernel, RatePass};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

#[derive(Clone)]
pub struct RateBinding(Arc<Plan>);

struct Plan {
    physical: Arc<Physical>,
    source: TextureView,
}
// Native conversion storage and the exact sampled handle survive wrappers;
// neither object keeps the source Surface, its Context or its byte authority.
struct Physical {
    pass: RatePass,
    _source: RetainedView,
}
#[derive(Default)]
pub(crate) struct Rates {
    kernel: Option<Arc<RateKernel>>,
    plans: HashMap<(usize, [u32; 16], [u32; 2], bool), Weak<Physical>>,
}
impl Device {
    pub fn rate_binding(
        &mut self,
        source: TextureView,
        rates: [u32; 16],
        extent: [u32; 2],
        flip_y: bool,
    ) -> Result<RateBinding, Error> {
        self.preparation.rate_binding(source, rates, extent, flip_y)
    }
}

impl Preparation {
    pub fn rate_binding(
        &self,
        source: TextureView,
        rates: [u32; 16],
        extent: [u32; 2],
        flip_y: bool,
    ) -> Result<RateBinding, Error> {
        let info = source.info();
        if !Arc::ptr_eq(&source.surface().0.ctx, self.context())
            || info.format != vk::Format::R8_UINT
            || info.kind != vk::ImageViewType::TYPE_2D
            || info.layers.len() != 1
            || info.levels.len() != 1
            || info.swizzle != [vk::ComponentSwizzle::IDENTITY; 4]
            || !info.usage.contains(vk::ImageUsageFlags::SAMPLED)
        {
            return Err(Error::Invalid(
                "NV palette lookup requires a scalar R8_UINT view on the render device",
            ));
        }
        let retained = source.retained();
        let key = (retained.identity(), rates, extent, flip_y);
        let mut cache = self
            .0
            .rates
            .lock()
            .map_err(|_| Error::Invalid("rate conversion cache poisoned"))?;
        if let Some(old) = cache.plans.get(&key).and_then(Weak::upgrade) {
            return Ok(RateBinding(Arc::new(Plan {
                physical: old,
                source,
            })));
        }
        let cv = match &cache.kernel {
            Some(k) => k,
            None => {
                let k = RateKernel::new(&self.context().renderer)
                    .map_err(|e| Error::Loader(format!("NV rate kernel: {e:?}")))?;
                cache.kernel.insert(k)
            }
        };
        let pass = unsafe { cv.prepare(retained.handle(), rates, extent[0], extent[1], flip_y) }
            .map_err(|e| Error::Loader(format!("NV rate image {extent:?} flip={flip_y}: {e:?}")))?;
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(||eprintln!("nvn: prepared GPU palette lookup; render area={extent:?} flip_y={flip_y} attachment palette={rates:?}"));
        let physical = Arc::new(Physical {
            pass,
            _source: retained,
        });
        if cache.plans.len() >= 128 && cache.plans.len() % 64 == 0 {
            cache.plans.retain(|_, p| p.strong_count() != 0);
        }
        cache.plans.insert(key, Arc::downgrade(&physical));
        Ok(RateBinding(Arc::new(Plan { physical, source })))
    }
}
impl RateBinding {
    // The plan fixes both views and conversion parameters, not source pixels.
    pub(crate) fn same_plan(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0.physical, &other.0.physical)
    }
    pub fn source(&self) -> &TextureView {
        &self.0.source
    }
    pub(crate) fn convert(&self, cmd: vk::CommandBuffer) {
        unsafe { self.0.physical.pass.record(cmd) }
    }
    pub(crate) fn order_reopen(&self, cmd: vk::CommandBuffer) {
        unsafe { self.0.physical.pass.order_reopen(cmd) }
    }
    pub(crate) fn attachment(&self) -> vk::RenderingFragmentShadingRateAttachmentInfoKHR<'static> {
        self.0.physical.pass.attachment()
    }
}
