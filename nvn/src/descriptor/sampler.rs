use crate::{Device, Error, Preparation, context::Context};
use ash::vk;
use native_vk::graphics::{GraphicsHeapBindingArray, HeapDescriptor, RetainedSampler};
pub use native_vk::graphics::{SamplerOptions, SamplerViewRequirements};
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
};

#[derive(Clone)]
pub struct Sampler(pub(super) Arc<SampleState>);

/// Original enabled logical device for immutable sampler/view capability facts.
/// This scalar retains no resource, registration, byte authority or lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SamplerViewDevice(u64);

pub(super) struct SampleState {
    pub(super) ctx: Arc<Context>,
    pub(super) handle: vk::Sampler,
    pub(super) heap: Option<HeapDescriptor>,
    pub(super) heap_singleton: OnceLock<GraphicsHeapBindingArray>,
    _native: RetainedSampler,
}

const CACHE_ENTRIES: usize = 256;
type Key = ([u32; 15], SamplerOptions);

#[derive(Default)]
pub(crate) struct Cache {
    live: VecDeque<(Key, Sampler)>,
    floor_reported: bool,
}

impl Cache {
    fn report_floor(
        &mut self,
        guest: &vk::SamplerCreateInfo<'_>,
        native: &vk::SamplerCreateInfo<'_>,
        heap: bool,
    ) {
        if self.floor_reported {
            return;
        }
        let guest_aniso = if guest.anisotropy_enable == 0 {
            1.0
        } else {
            guest.max_anisotropy
        };
        if native.max_anisotropy > guest_aniso {
            self.floor_reported = true;
            eprintln!(
                "nvn: sampler floor reached guest={}x native={}x heap={heap} lod={}..{} bias={}",
                guest_aniso,
                native.max_anisotropy,
                native.min_lod,
                native.max_lod,
                native.mip_lod_bias,
            );
        }
    }
}

fn key(info: &vk::SamplerCreateInfo<'_>, options: SamplerOptions) -> Key {
    // The device has already excluded flags and chains and canonicalized
    // disabled compare and anisotropy. Guest wrap emulation stays with the
    // original SamplerRows; it is not part of the physical sampler.
    (
        [
            info.mag_filter.as_raw() as u32,
            info.min_filter.as_raw() as u32,
            info.mipmap_mode.as_raw() as u32,
            info.address_mode_u.as_raw() as u32,
            info.address_mode_v.as_raw() as u32,
            info.address_mode_w.as_raw() as u32,
            info.mip_lod_bias.to_bits(),
            info.anisotropy_enable,
            info.max_anisotropy.to_bits(),
            info.compare_enable,
            info.compare_op.as_raw() as u32,
            info.min_lod.to_bits(),
            info.max_lod.to_bits(),
            info.border_color.as_raw() as u32,
            info.unnormalized_coordinates,
        ],
        options,
    )
}

impl Device {
    pub fn sampler(&self, info: &vk::SamplerCreateInfo<'_>) -> Result<Sampler, Error> {
        self.preparation.sampler(info)
    }

    pub fn sampler_with_options(
        &self,
        info: &vk::SamplerCreateInfo<'_>,
        options: SamplerOptions,
    ) -> Result<Sampler, Error> {
        self.preparation.sampler_with_options(info, options)
    }

    pub fn sampler_view_supported(
        &self,
        requirements: SamplerViewRequirements,
        format: vk::Format,
        aspects: vk::ImageAspectFlags,
        swizzled: bool,
        stages: vk::ShaderStageFlags,
    ) -> Result<(), Error> {
        self.preparation
            .sampler_view_supported(requirements, format, aspects, swizzled, stages)
    }
}

impl Preparation {
    pub fn sampler_view_device(&self) -> SamplerViewDevice {
        SamplerViewDevice(self.context().renderer.trace_owner())
    }

    pub fn sampler_view_supported(
        &self,
        requirements: SamplerViewRequirements,
        format: vk::Format,
        aspects: vk::ImageAspectFlags,
        swizzled: bool,
        stages: vk::ShaderStageFlags,
    ) -> Result<(), Error> {
        let ctx = self.context();
        let format =
            crate::astc::Format::emulated(format, ctx.caps.core.texture_compression_astc_ldr != 0)
                .map_or(format, |astc| astc.decoded());
        ctx.renderer
            .sampler_view_supported(requirements, format, aspects, swizzled, stages)
            .map_err(|_| {
                Error::Invalid(
                    "sampled view is incompatible with the enabled native sampler features",
                )
            })
    }

    pub fn sampler(&self, guest: &vk::SamplerCreateInfo<'_>) -> Result<Sampler, Error> {
        self.sampler_with_options(guest, SamplerOptions::default())
    }

    pub fn sampler_with_options(
        &self,
        guest: &vk::SamplerCreateInfo<'_>,
        options: SamplerOptions,
    ) -> Result<Sampler, Error> {
        let ctx = self.context();
        let spec = ctx
            .renderer
            .qualify_sampler(guest, options)
            .map_err(|_| Error::Invalid("sampler parameters or enabled device features"))?;
        let info = spec.info();
        let key = key(info, spec.options());
        let mut cache = self
            .0
            .samplers
            .lock()
            .map_err(|_| Error::Invalid("sampler cache poisoned"))?;
        if let Some(index) = cache.live.iter().position(|(other, _)| *other == key) {
            let entry = cache.live.remove(index).unwrap();
            let sampler = entry.1.clone();
            cache.live.push_front(entry);
            cache.report_floor(guest, &info, sampler.0.heap.is_some());
            return Ok(sampler);
        }
        let native = ctx
            .renderer
            .create_qualified_sampler(&spec)
            .map_err(|_| Error::Invalid("native sampler creation or custom border capacity"))?;
        let heap = native.heap().cloned();
        let handle = native.handle();
        cache.report_floor(guest, &info, heap.is_some());
        let sampler = Sampler(Arc::new(SampleState {
            ctx: ctx.clone(),
            handle,
            heap,
            heap_singleton: Default::default(),
            _native: native,
        }));
        cache.live.push_front((key, sampler.clone()));
        let retired = if cache.live.len() > CACHE_ENTRIES {
            cache.live.pop_back()
        } else {
            None
        };
        drop(cache);
        drop(retired);
        Ok(sampler)
    }
}
