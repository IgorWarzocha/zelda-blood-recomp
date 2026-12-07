use crate::{Device, Error, Preparation, context::Context};
use ash::vk;
use native_vk::graphics::{GraphicsHeapBindingArray, HeapDescriptor, RetainedSampler};
pub use native_vk::graphics::{SamplerOptions, SamplerViewRequirements};
use platform::fast_hash::FastHashMap;
use std::{
    collections::VecDeque,
    sync::{
        Arc, OnceLock, Weak,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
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

const CACHE_ENTRIES: usize = 2048;
type Key = ([u32; 15], SamplerOptions);

#[derive(Default)]
pub(crate) struct Cache {
    live: FastHashMap<Key, Sampler>,
    /// Weak index of evicted-but-still-referenced samplers so identical specs
    /// (especially custom border colors, capped at 4096 on RADV) always deduplicate.
    weak: FastHashMap<Key, Weak<SampleState>>,
    order: VecDeque<Key>,
    floor_reported: AtomicBool,
}

impl Cache {
    fn report_floor(
        &self,
        guest: &vk::SamplerCreateInfo<'_>,
        native: &vk::SamplerCreateInfo<'_>,
        heap: bool,
    ) {
        if self.floor_reported.load(Relaxed) {
            return;
        }
        let guest_aniso = if guest.anisotropy_enable == 0 {
            1.0
        } else {
            guest.max_anisotropy
        };
        if native.max_anisotropy > guest_aniso && !self.floor_reported.swap(true, Relaxed) {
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

impl crate::Preparation {
    pub fn place_direct_sampler(&self, index: u32, sampler: &Sampler) -> Result<(), Error> {
        let Some(desc) = sampler.0.heap.as_ref() else {
            return Ok(());
        };
        self.context()
            .renderer
            .direct_place(true, index, desc)
            .map_err(|e| Error::Loader(format!("retained graphics descriptor heap: {e:?}")))
    }
}

impl Device {
    pub fn place_direct_sampler(&self, index: u32, sampler: &Sampler) -> Result<(), Error> {
        let Some(desc) = sampler.0.heap.as_ref() else {
            return Ok(());
        };
        self.preparation
            .context()
            .renderer
            .direct_place(true, index, desc)
            .map_err(|e| Error::Loader(format!("retained graphics descriptor heap: {e:?}")))
    }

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
        {
            let cache = self
                .0
                .samplers
                .read()
                .map_err(|_| Error::Invalid("sampler cache poisoned"))?;
            if let Some(sampler) = cache.live.get(&key) {
                let sampler = sampler.clone();
                cache.report_floor(guest, &info, sampler.0.heap.is_some());
                return Ok(sampler);
            }
            if let Some(state) = cache.weak.get(&key).and_then(Weak::upgrade) {
                let sampler = Sampler(state);
                cache.report_floor(guest, &info, sampler.0.heap.is_some());
                return Ok(sampler);
            }
        }
        let native = ctx
            .renderer
            .create_qualified_sampler(&spec)
            .map_err(|_| Error::Invalid("native sampler creation or custom border capacity"))?;
        let heap = native.heap().cloned();
        let handle = native.handle();
        let sampler = Sampler(Arc::new(SampleState {
            ctx: ctx.clone(),
            handle,
            heap,
            heap_singleton: Default::default(),
            _native: native,
        }));
        let mut cache = self
            .0
            .samplers
            .write()
            .map_err(|_| Error::Invalid("sampler cache poisoned"))?;
        if let Some(existing) = cache
            .live
            .get(&key)
            .cloned()
            .or_else(|| cache.weak.get(&key).and_then(Weak::upgrade).map(Sampler))
        {
            cache.report_floor(guest, &info, existing.0.heap.is_some());
            drop(cache);
            drop(sampler);
            return Ok(existing);
        }
        cache.report_floor(guest, &info, sampler.0.heap.is_some());
        cache.weak.remove(&key);
        cache.live.insert(key, sampler.clone());
        cache.order.push_back(key);
        let mut retired = None;
        if cache.live.len() > CACHE_ENTRIES
            && let Some(evict) = cache.order.pop_front()
            && let Some(old) = cache.live.remove(&evict)
        {
            cache.weak.insert(evict, Arc::downgrade(&old.0));
            if cache.weak.len() > CACHE_ENTRIES * 2 {
                cache.weak.retain(|_, w| w.strong_count() != 0);
            }
            retired = Some(old);
        }
        drop(cache);
        drop(retired);
        Ok(sampler)
    }
}
