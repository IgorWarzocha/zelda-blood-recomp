//! Immutable physical-device capabilities, shared by admission and compilation.
use ash::vk;
use std::{collections::HashMap, sync::Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ImageKey {
    format: vk::Format,
    kind: vk::ImageType,
    tiling: vk::ImageTiling,
    usage: vk::ImageUsageFlags,
    flags: vk::ImageCreateFlags,
}

pub(in crate::gpu) struct Formats {
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    formats: Mutex<HashMap<vk::Format, vk::FormatProperties>>,
    optimal2: Mutex<HashMap<vk::Format, vk::FormatFeatureFlags2>>,
    images: Mutex<HashMap<ImageKey, Result<vk::ImageFormatProperties, vk::Result>>>,
}

impl Formats {
    pub(super) fn new(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Self {
        Self {
            instance: instance.clone(),
            physical,
            formats: Mutex::new(HashMap::new()),
            optimal2: Mutex::new(HashMap::new()),
            images: Mutex::new(HashMap::new()),
        }
    }

    pub(in crate::gpu) fn format(&self, format: vk::Format) -> vk::FormatProperties {
        let mut cache = self.formats.lock().unwrap_or_else(|p| p.into_inner());
        *cache.entry(format).or_insert_with(|| unsafe {
            self.instance
                .get_physical_device_format_properties(self.physical, format)
        })
    }

    pub(in crate::gpu) fn optimal_features2(&self, format: vk::Format) -> vk::FormatFeatureFlags2 {
        let mut cache = self.optimal2.lock().unwrap_or_else(|p| p.into_inner());
        *cache.entry(format).or_insert_with(|| {
            let mut features = vk::FormatProperties3::default();
            unsafe {
                self.instance.get_physical_device_format_properties2(
                    self.physical,
                    format,
                    &mut vk::FormatProperties2::default().push_next(&mut features),
                );
            }
            features.optimal_tiling_features
        })
    }

    pub(in crate::gpu) fn image(
        &self,
        format: vk::Format,
        kind: vk::ImageType,
        tiling: vk::ImageTiling,
        usage: vk::ImageUsageFlags,
        flags: vk::ImageCreateFlags,
    ) -> Result<vk::ImageFormatProperties, vk::Result> {
        let key = ImageKey {
            format,
            kind,
            tiling,
            usage,
            flags,
        };
        let mut cache = self.images.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(result) = cache.get(&key) {
            return *result;
        }
        let result = unsafe {
            self.instance.get_physical_device_image_format_properties(
                self.physical,
                format,
                kind,
                tiling,
                usage,
                flags,
            )
        };
        // Unsupported combinations are device facts. Allocation or other
        // transient failures remain the current call's original error.
        if result.is_ok() || matches!(result, Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)) {
            cache.insert(key, result);
        }
        result
    }
}
