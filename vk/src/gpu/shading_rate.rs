//! Native rate capability boundary with visible coverage-preserving refinement.
use super::{adapter::Adapter, instance::Loaded};
use crate::Error;
use ash::vk;

pub(super) struct Capabilities {
    pub primitive: bool,
    pub nontrivial_combiners: bool,
    pub texel: vk::Extent2D,
    pub rates: Vec<vk::Extent2D>,
    pub rate_samples: Vec<(vk::Extent2D, vk::SampleCountFlags)>,
    pub shader_sample_mask: bool,
}

pub(super) fn extent(encoded: u32) -> vk::Extent2D {
    vk::Extent2D {
        width: 1 << ((encoded >> 2) & 3),
        height: 1 << (encoded & 3),
    }
}

pub(super) fn combine(
    primitive: u32,
    attachment: u32,
    op: vk::FragmentShadingRateCombinerOpKHR,
) -> u32 {
    let component = |a: u32, b: u32| match op {
        vk::FragmentShadingRateCombinerOpKHR::MIN => a.min(b),
        vk::FragmentShadingRateCombinerOpKHR::MAX => a.max(b),
        vk::FragmentShadingRateCombinerOpKHR::KEEP => a,
        _ => b, // Only KEEP/REPLACE/MIN/MAX pass pipeline validation.
    };
    (component(primitive >> 2, attachment >> 2) << 2) | component(primitive & 3, attachment & 3)
}

impl Capabilities {
    /// Keep supported rates exact; otherwise choose the largest native fragment
    /// that tiles the requested fragment. Never merge coverage or skip work.
    /// This is a fidelity fallback, not exact invocation-frequency emulation.
    pub(super) fn supports(&self, rate: vk::Extent2D, samples: vk::SampleCountFlags) -> bool {
        self.rate_samples
            .iter()
            .any(|(size, counts)| *size == rate && counts.contains(samples))
    }

    pub(super) fn refine_for(
        &self,
        encoded: u32,
        sample_mask_full_rate: bool,
        samples: vk::SampleCountFlags,
    ) -> Result<u32, Error> {
        if encoded & !15 != 0 {
            return Err(Error::Unsupported);
        }
        let requested = extent(encoded);
        let native = self
            .rates
            .iter()
            .copied()
            .filter(|r| {
                r.width.is_power_of_two()
                    && r.height.is_power_of_two()
                    && r.width <= requested.width
                    && r.height <= requested.height
                    && requested.width % r.width == 0
                    && requested.height % r.height == 0
                    && self.supports(*r, samples)
                    && (!sample_mask_full_rate || (r.width == 1 && r.height == 1))
            })
            .max_by_key(|r| (r.width * r.height, r.width.min(r.height), r.width))
            .ok_or(Error::Unsupported)?;
        if native != requested {
            use std::sync::atomic::{AtomicU64, Ordering};
            static REPORTED: AtomicU64 = AtomicU64::new(0);
            let bit = 1u64 << (encoded + if sample_mask_full_rate { 16 } else { 0 });
            if REPORTED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                eprintln!(
                    "vk.shading_rate_fallback: requested={}x{} native={}x{} reason={} fragment_invocations_up_to={}x; all raster coverage and shader operations retained; finer interpolation/derivatives/implicit LOD and invocation-frequency side effects may differ (not exact guest VRS)",
                    requested.width,
                    requested.height,
                    native.width,
                    native.height,
                    if sample_mask_full_rate {
                        "coarse-shading-with-shader-SampleMask-unavailable"
                    } else {
                        "native-fragment-size-unavailable"
                    },
                    (requested.width * requested.height) / (native.width * native.height)
                );
            }
        }
        Ok((native.width.trailing_zeros() << 2) | native.height.trailing_zeros())
    }
}

pub(super) fn query(loaded: &Loaded, adapter: &Adapter) -> Option<Capabilities> {
    let mut rates = vk::PhysicalDeviceFragmentShadingRateFeaturesKHR::default();
    let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut rates);
    unsafe {
        loaded
            .instance()
            .get_physical_device_features2(adapter.physical, &mut features)
    };
    if rates.pipeline_fragment_shading_rate == 0 || rates.attachment_fragment_shading_rate == 0 {
        return None;
    }
    let primitive = rates.primitive_fragment_shading_rate != 0;
    let mut rates = vk::PhysicalDeviceFragmentShadingRatePropertiesKHR::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut rates);
    unsafe {
        loaded
            .instance()
            .get_physical_device_properties2(adapter.physical, &mut properties)
    };
    let format = unsafe {
        loaded
            .instance()
            .get_physical_device_format_properties(adapter.physical, vk::Format::R8_UINT)
    };
    if !format.optimal_tiling_features.contains(
        vk::FormatFeatureFlags::STORAGE_IMAGE
            | vk::FormatFeatureFlags::FRAGMENT_SHADING_RATE_ATTACHMENT_KHR,
    ) || rates.fragment_shading_rate_with_shader_depth_stencil_writes == 0
        || rates.fragment_shading_rate_with_sample_mask == 0
    {
        return None;
    }
    let loader = ash::khr::fragment_shading_rate::Instance::new(loaded.entry(), loaded.instance());
    let query_rates = loader.fp().get_physical_device_fragment_shading_rates_khr;
    let mut count = 0;
    let result = unsafe { query_rates(adapter.physical, &mut count, std::ptr::null_mut()) };
    if result != vk::Result::SUCCESS {
        return None;
    }
    let mut supported = vec![vk::PhysicalDeviceFragmentShadingRateKHR::default(); count as usize];
    let result = unsafe { query_rates(adapter.physical, &mut count, supported.as_mut_ptr()) };
    if result != vk::Result::SUCCESS {
        return None;
    }
    supported.truncate(count as usize);
    let rate_samples: Vec<_> = supported
        .iter()
        .map(|r| (r.fragment_size, r.sample_counts))
        .collect();
    let supported: Vec<_> = supported
        .into_iter()
        .filter(|r| r.sample_counts.contains(vk::SampleCountFlags::TYPE_1))
        .map(|r| r.fragment_size)
        .collect();
    let texel = rates.min_fragment_shading_rate_attachment_texel_size;
    // NV rate-image cells cover 16x16 framebuffer pixels. The GPU lookup
    // resamples into hardware attachment cells; no cell may straddle two NV cells.
    if texel.width == 0 || texel.height == 0 || 16 % texel.width != 0 || 16 % texel.height != 0 {
        return None;
    }
    eprintln!(
        "vk: native KHR fragment shading rate primitive={primitive} nontrivial_combiners={} attachment texel={texel:?} rates={supported:?}",
        rates.fragment_shading_rate_non_trivial_combiner_ops != 0
    );
    Some(Capabilities {
        primitive,
        nontrivial_combiners: rates.fragment_shading_rate_non_trivial_combiner_ops != 0,
        texel,
        rates: supported,
        rate_samples,
        shader_sample_mask: rates.fragment_shading_rate_with_shader_sample_mask != 0,
    })
}
