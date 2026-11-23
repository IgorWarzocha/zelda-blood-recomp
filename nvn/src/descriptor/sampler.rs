use super::heap;
use crate::{Device, Error, Preparation, context::Context};
use ash::vk;
use native_vk::graphics::{GraphicsHeapBindingArray, HeapDescriptor};
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
};

#[derive(Clone)]
pub struct Sampler(pub(super) Arc<SampleState>);

pub(super) struct SampleState {
    pub(super) ctx: Arc<Context>,
    pub(super) handle: vk::Sampler,
    pub(super) heap: Option<HeapDescriptor>,
    pub(super) heap_singleton: OnceLock<GraphicsHeapBindingArray>,
}

impl Drop for SampleState {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_sampler(self.handle, None) }
    }
}

const CACHE_ENTRIES: usize = 256;
type Key = [u32; 15];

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

fn key(info: &vk::SamplerCreateInfo<'_>) -> Key {
    // The device has already excluded flags and chains and canonicalized
    // disabled compare and anisotropy. Guest wrap emulation stays with the
    // original SamplerRows; it is not part of the physical sampler.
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
    ]
}

impl Device {
    pub fn sampler(&self, info: &vk::SamplerCreateInfo<'_>) -> Result<Sampler, Error> {
        self.preparation.sampler(info)
    }
}

impl Preparation {
    pub fn sampler(&self, guest: &vk::SamplerCreateInfo<'_>) -> Result<Sampler, Error> {
        let ctx = self.context();
        let info = ctx
            .renderer
            .sampler_spec(guest)
            .map_err(|_| Error::Invalid("sampler parameters or enabled device features"))?;
        let key = key(&info);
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
        let heap = if ctx.caps.graphics_descriptor_heap {
            Some(unsafe { ctx.renderer.encode_heap_sampler(&info) }.map_err(heap::error)?)
        } else {
            None
        };
        let handle = unsafe { ctx.vk.create_sampler(&info, None) }?;
        cache.report_floor(guest, &info, heap.is_some());
        let sampler = Sampler(Arc::new(SampleState {
            ctx: ctx.clone(),
            handle,
            heap,
            heap_singleton: Default::default(),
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
