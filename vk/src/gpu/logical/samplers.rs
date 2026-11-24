//! Sampler capabilities retained from the features actually enabled on the device.
use ash::vk;
use std::sync::atomic::AtomicU32;

#[derive(Clone, Copy, Debug, Default)]
pub struct SamplerCapabilities {
    pub custom_border_color: bool,
    pub custom_border_without_format: bool,
    pub border_swizzle_from_image: bool,
    pub minmax: bool,
    pub minmax_component_mapping: bool,
    pub max_custom_border_samplers: u32,
}

pub(in crate::gpu) struct State {
    pub caps: SamplerCapabilities,
    pub live_custom: AtomicU32,
}

pub(super) struct Features {
    custom: vk::PhysicalDeviceCustomBorderColorFeaturesEXT<'static>,
    swizzle: vk::PhysicalDeviceBorderColorSwizzleFeaturesEXT<'static>,
    caps: SamplerCapabilities,
}

impl Features {
    pub fn query(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        has: impl Fn(&std::ffi::CStr) -> bool,
        minmax: bool,
    ) -> Self {
        let has_custom = has(ash::ext::custom_border_color::NAME);
        let has_swizzle = has(ash::ext::border_color_swizzle::NAME);
        let mut custom = vk::PhysicalDeviceCustomBorderColorFeaturesEXT::default();
        let mut swizzle = vk::PhysicalDeviceBorderColorSwizzleFeaturesEXT::default();
        let mut query = vk::PhysicalDeviceFeatures2::default();
        query = super::policy::select(query, has_custom, &mut custom);
        query = super::policy::select(query, has_swizzle, &mut swizzle);
        unsafe { instance.get_physical_device_features2(physical, &mut query) };
        let mut border = vk::PhysicalDeviceCustomBorderColorPropertiesEXT::default();
        let mut reduction = vk::PhysicalDeviceSamplerFilterMinmaxProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut reduction);
        if has_custom {
            properties = properties.push_next(&mut border);
        }
        unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
        let caps = SamplerCapabilities {
            custom_border_color: has_custom && custom.custom_border_colors != 0,
            custom_border_without_format: has_custom
                && custom.custom_border_colors != 0
                && custom.custom_border_color_without_format != 0,
            border_swizzle_from_image: has_swizzle
                && swizzle.border_color_swizzle != 0
                && swizzle.border_color_swizzle_from_image != 0,
            minmax,
            minmax_component_mapping: reduction.filter_minmax_image_component_mapping != 0,
            max_custom_border_samplers: border.max_custom_border_color_samplers,
        };
        eprintln!(
            "vk: enabled native sampler capabilities {caps:?}; unsupported border/filter consumers fail explicitly"
        );
        Self {
            // Fresh nodes cannot carry unrelated queried features into device creation.
            custom: vk::PhysicalDeviceCustomBorderColorFeaturesEXT::default()
                .custom_border_colors(caps.custom_border_color)
                .custom_border_color_without_format(caps.custom_border_without_format),
            swizzle: vk::PhysicalDeviceBorderColorSwizzleFeaturesEXT::default()
                .border_color_swizzle(caps.border_swizzle_from_image)
                .border_color_swizzle_from_image(caps.border_swizzle_from_image),
            caps,
        }
    }

    pub fn state(&self) -> State {
        State {
            caps: self.caps,
            live_custom: AtomicU32::new(0),
        }
    }

    pub fn extensions(&self, names: &mut Vec<*const std::ffi::c_char>) {
        if self.caps.custom_border_color {
            names.push(ash::ext::custom_border_color::NAME.as_ptr());
        }
        if self.caps.border_swizzle_from_image {
            names.push(ash::ext::border_color_swizzle::NAME.as_ptr());
        }
    }

    pub fn enable<'a>(
        &'a mut self,
        mut features: vk::PhysicalDeviceFeatures2<'a>,
    ) -> vk::PhysicalDeviceFeatures2<'a> {
        if self.caps.custom_border_color {
            features = features.push_next(&mut self.custom);
        }
        if self.caps.border_swizzle_from_image {
            features = features.push_next(&mut self.swizzle);
        }
        features
    }
}
