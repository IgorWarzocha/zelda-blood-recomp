//! One enabled receipt for dynamic vertex input and core 1.4 instance divisors.
use ash::vk;

#[derive(Clone, Copy, Debug)]
pub struct VertexDivisorCaps {
    pub max_divisor: u32,
    pub nonzero_first_instance: bool,
}

pub(super) struct Features {
    dynamic: vk::PhysicalDeviceVertexInputDynamicStateFeaturesEXT<'static>,
    divisor: vk::PhysicalDeviceVertexAttributeDivisorFeaturesKHR<'static>,
    caps: VertexDivisorCaps,
}

impl Features {
    pub fn query(loaded: &super::Loaded, adapter: &super::Adapter, available: bool) -> Self {
        let mut dynamic = vk::PhysicalDeviceVertexInputDynamicStateFeaturesEXT::default();
        let mut divisor = vk::PhysicalDeviceVertexAttributeDivisorFeaturesKHR::default();
        let mut properties = vk::PhysicalDeviceVertexAttributeDivisorPropertiesKHR::default();
        if available {
            // Adapter admission already requires Vulkan 1.4. The KHR names in
            // the pinned bindings alias the promoted core structures.
            unsafe {
                loaded.instance().get_physical_device_features2(
                    adapter.physical,
                    &mut vk::PhysicalDeviceFeatures2::default()
                        .push_next(&mut divisor)
                        .push_next(&mut dynamic),
                );
                loaded.instance().get_physical_device_properties2(
                    adapter.physical,
                    &mut vk::PhysicalDeviceProperties2::default().push_next(&mut properties),
                );
            }
        }
        let enabled = dynamic.vertex_input_dynamic_state != 0;
        let divisors = enabled && divisor.vertex_attribute_instance_rate_divisor != 0;
        let caps = VertexDivisorCaps {
            max_divisor: if divisors {
                properties.max_vertex_attrib_divisor
            } else {
                1
            },
            nonzero_first_instance: divisors && properties.supports_non_zero_first_instance != 0,
        };
        eprintln!(
            "vk: NVN dynamic vertex input enabled={enabled} divisors={caps:?}; fixed vertex fetch remains the capability fallback"
        );
        Self {
            dynamic: vk::PhysicalDeviceVertexInputDynamicStateFeaturesEXT::default()
                .vertex_input_dynamic_state(enabled),
            // NVN divisor zero selects vertex rate, not Vulkan's constant
            // instance attribute. Do not enable an unused zero-divisor mode.
            divisor: vk::PhysicalDeviceVertexAttributeDivisorFeaturesKHR::default()
                .vertex_attribute_instance_rate_divisor(divisors),
            caps,
        }
    }

    pub fn dynamic(&self) -> bool {
        self.dynamic.vertex_input_dynamic_state != 0
    }

    pub fn caps(&self) -> VertexDivisorCaps {
        self.caps
    }

    pub fn enable<'a>(
        &'a mut self,
        mut features: vk::PhysicalDeviceFeatures2<'a>,
    ) -> vk::PhysicalDeviceFeatures2<'a> {
        if self.dynamic() {
            features = features.push_next(&mut self.dynamic);
            if self.divisor.vertex_attribute_instance_rate_divisor != 0 {
                features = features.push_next(&mut self.divisor);
            }
        }
        features
    }
}
