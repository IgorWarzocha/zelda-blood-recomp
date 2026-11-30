//! Device capability queries, feature structs, and queue planning.

pub(super) mod depth_copy {
    //! Maintenance10 ABI from the Vulkan registry, newer than the pinned Ash.
    use super::super::{Adapter, Loaded, Logical};
    use ash::vk;
    use std::{
        ffi::{CStr, c_void},
        ptr,
    };

    pub(in crate::gpu::logical) const NAME: &CStr = c"VK_KHR_maintenance10";
    const DEPTH_COPY_ON_COMPUTE: u64 = 1 << 52;
    const STENCIL_COPY_ON_COMPUTE: u64 = 1 << 54;

    #[repr(C)]
    pub(in crate::gpu::logical) struct Features {
        s_type: vk::StructureType,
        p_next: *mut c_void,
        enabled: vk::Bool32,
    }

    unsafe impl vk::TaggedStructure for Features {
        const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_630_000);
    }
    unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
    unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

    impl Features {
        pub(in crate::gpu::logical) fn query(
            loaded: &Loaded,
            adapter: &Adapter,
            available: bool,
        ) -> Self {
            use vk::TaggedStructure;
            let mut out = Self {
                s_type: Self::STRUCTURE_TYPE,
                p_next: ptr::null_mut(),
                enabled: vk::FALSE,
            };
            if available {
                unsafe {
                    loaded.instance().get_physical_device_features2(
                        adapter.physical,
                        &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut out),
                    );
                }
                out.p_next = ptr::null_mut();
            }
            out
        }

        pub(in crate::gpu::logical) fn enabled(&self) -> bool {
            self.enabled != 0
        }
    }

    impl Logical {
        pub(in crate::gpu) fn texture_copy_format(
            &self,
            format: vk::Format,
            aspect: vk::ImageAspectFlags,
        ) -> Result<(), &'static str> {
            if aspect == vk::ImageAspectFlags::COLOR || self.texture_compute.is_none() {
                return Ok(());
            }
            if !self.maintenance10 {
                return Err("depth-stencil-copy-maintenance10-disabled");
            }
            let required = match aspect {
                vk::ImageAspectFlags::DEPTH => DEPTH_COPY_ON_COMPUTE,
                vk::ImageAspectFlags::STENCIL => STENCIL_COPY_ON_COMPUTE,
                _ => return Err("copy-aspect"),
            };
            let features = self.formats.optimal_features2(format);
            if features.as_raw() & required != 0 {
                Ok(())
            } else {
                Err("depth-stencil-copy-compute-format")
            }
        }
    }
}

pub(super) mod float_controls {
    //! The ordinary F16 ALU contract is independent of matrix tiles and subgroups.
    use super::super::{Adapter, Loaded};
    use ash::vk;

    pub(in crate::gpu::logical) struct Contracts {
        pub preserved_float16: bool,
        /// shaderDenormFlushToZeroFloat32 with denorm independence of 32-bit or all
        /// widths. `.FTZ` `.DNZ` multiplies may then declare DenormFlushToZero 32.
        pub denorm_flush_32: bool,
    }

    pub(in crate::gpu::logical) fn contracts(
        loaded: &Loaded,
        adapter: &Adapter,
        shader_float16: bool,
    ) -> Contracts {
        let mut floats = vk::PhysicalDeviceVulkan12Properties::default();
        unsafe {
            loaded.instance().get_physical_device_properties2(
                adapter.physical,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut floats),
            );
        }
        let preserved_float16 = shader_float16
            && floats.shader_denorm_preserve_float16 != 0
            && floats.shader_rounding_mode_rte_float16 != 0
            && floats.denorm_behavior_independence != vk::ShaderFloatControlsIndependence::NONE
            && floats.rounding_mode_independence != vk::ShaderFloatControlsIndependence::NONE;
        let denorm_flush_32 = floats.shader_denorm_flush_to_zero_float32 != 0
            && matches!(
                floats.denorm_behavior_independence,
                vk::ShaderFloatControlsIndependence::TYPE_32_ONLY
                    | vk::ShaderFloatControlsIndependence::ALL
            );
        eprintln!(
            "vk: native packed F16 enabled={preserved_float16} denorm_flush_32={denorm_flush_32} shader_float16={shader_float16} denorm_preserve16={} rte16={} denorm_flush32={} denorm_independence={:?} rounding_independence={:?}; packed F16 is independent of cooperative-matrix/subgroup support",
            floats.shader_denorm_preserve_float16 != 0,
            floats.shader_rounding_mode_rte_float16 != 0,
            floats.shader_denorm_flush_to_zero_float32 != 0,
            floats.denorm_behavior_independence,
            floats.rounding_mode_independence,
        );
        Contracts {
            preserved_float16,
            denorm_flush_32,
        }
    }
}

pub(super) mod fma {
    //! VK_KHR_shader_fma ABI missing from the pinned Ash 1.3.281 bindings.
    use super::super::{Adapter, Loaded};
    use ash::vk;
    use std::ffi::{CStr, c_char, c_void};

    pub(in crate::gpu::logical) const NAME: &CStr = c"VK_KHR_shader_fma";

    #[repr(C)]
    pub(in crate::gpu::logical) struct Features {
        s_type: vk::StructureType,
        p_next: *mut c_void,
        float16: vk::Bool32,
        float32: vk::Bool32,
        float64: vk::Bool32,
    }

    impl Default for Features {
        fn default() -> Self {
            Self {
                s_type: vk::StructureType::from_raw(1_000_579_000),
                p_next: std::ptr::null_mut(),
                float16: vk::FALSE,
                float32: vk::FALSE,
                float64: vk::FALSE,
            }
        }
    }
    unsafe impl vk::TaggedStructure for Features {
        const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_579_000);
    }
    unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
    unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

    pub(in crate::gpu::logical) fn query(
        loaded: &Loaded,
        adapter: &Adapter,
        available: bool,
        half: bool,
    ) -> Features {
        let mut support = Features::default();
        if available {
            unsafe {
                loaded.instance().get_physical_device_features2(
                    adapter.physical,
                    &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut support),
                );
            }
        }
        let enabled = Features {
            float16: (half && support.float16 != 0).into(),
            float32: (support.float32 != 0).into(),
            ..Features::default()
        };
        eprintln!(
            "vk: native exact shader FMA float16={} float32={}; rounding and denorm contracts unchanged",
            enabled.float16 != 0,
            enabled.float32 != 0
        );
        enabled
    }

    impl Features {
        pub(in crate::gpu::logical) fn state(&self) -> (bool, bool) {
            (self.float16 != 0, self.float32 != 0)
        }

        pub(in crate::gpu::logical) fn extensions(&self, names: &mut Vec<*const c_char>) {
            if self.float16 != 0 || self.float32 != 0 {
                names.push(NAME.as_ptr());
            }
        }

        pub(in crate::gpu::logical) fn enable<'a>(
            &'a mut self,
            features: vk::PhysicalDeviceFeatures2<'a>,
        ) -> vk::PhysicalDeviceFeatures2<'a> {
            if self.float16 != 0 || self.float32 != 0 {
                features.push_next(self)
            } else {
                features
            }
        }
    }
}

pub(super) mod generated {
    //! EXT generated-command enablement, qualified independently of optional pipeline switching.
    use crate::graphics::GeneratedCommandsCaps;
    use ash::vk;
    use ash::vk::TaggedStructure;
    use std::ffi::c_void;

    pub(in crate::gpu::logical) const NAME: &std::ffi::CStr = c"VK_EXT_device_generated_commands";

    #[repr(C)]
    pub(in crate::gpu::logical) struct Features {
        s_type: vk::StructureType,
        p_next: *mut c_void,
        device_generated_commands: vk::Bool32,
        dynamic_generated_pipeline_layout: vk::Bool32,
    }
    impl Default for Features {
        fn default() -> Self {
            Self {
                s_type: Self::STRUCTURE_TYPE,
                p_next: std::ptr::null_mut(),
                device_generated_commands: 0,
                dynamic_generated_pipeline_layout: 0,
            }
        }
    }
    unsafe impl vk::TaggedStructure for Features {
        const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_572_000);
    }
    unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}

    #[repr(C)]
    struct Properties {
        s_type: vk::StructureType,
        p_next: *mut c_void,
        max_indirect_pipeline_count: u32,
        max_indirect_shader_object_count: u32,
        max_indirect_sequence_count: u32,
        max_indirect_commands_token_count: u32,
        max_indirect_commands_token_offset: u32,
        max_indirect_commands_indirect_stride: u32,
        supported_indirect_commands_input_modes: u32,
        supported_indirect_commands_shader_stages: vk::ShaderStageFlags,
        supported_indirect_commands_shader_stages_pipeline_binding: vk::ShaderStageFlags,
        supported_indirect_commands_shader_stages_shader_binding: vk::ShaderStageFlags,
        device_generated_commands_transform_feedback: vk::Bool32,
        device_generated_commands_multi_draw_indirect_count: vk::Bool32,
    }
    impl Default for Properties {
        fn default() -> Self {
            Self {
                s_type: Self::STRUCTURE_TYPE,
                ..unsafe { std::mem::zeroed() }
            }
        }
    }
    unsafe impl vk::TaggedStructure for Properties {
        const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_572_001);
    }
    unsafe impl vk::ExtendsPhysicalDeviceProperties2 for Properties {}

    pub(in crate::gpu::logical) fn query(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        available: bool,
    ) -> (Features, Option<GeneratedCommandsCaps>) {
        let mut feature = Features::default();
        let mut properties = Properties::default();
        let mut device = vk::PhysicalDeviceProperties2::default().push_next(&mut properties);
        if available {
            unsafe {
                instance.get_physical_device_features2(
                    physical,
                    &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut feature),
                );
                instance.get_physical_device_properties2(physical, &mut device);
            }
        }
        let required = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
        let enabled = available
            && feature.device_generated_commands != 0
            && properties
                .supported_indirect_commands_shader_stages
                .contains(required)
            && properties.max_indirect_sequence_count > 1
            && properties.max_indirect_commands_token_count >= 2;
        feature.p_next = std::ptr::null_mut();
        feature.device_generated_commands = enabled.into();
        feature.dynamic_generated_pipeline_layout = 0;
        let stages = properties.supported_indirect_commands_shader_stages;
        let caps = enabled.then_some(GeneratedCommandsCaps {
            stages,
            max_sequences: properties.max_indirect_sequence_count,
            max_tokens: properties.max_indirect_commands_token_count,
            max_token_offset: properties.max_indirect_commands_token_offset,
            max_stride: properties.max_indirect_commands_indirect_stride,
            vulkan_index_buffer: properties.supported_indirect_commands_input_modes & 1 != 0,
            multi_draw_indirect_count: properties
                .device_generated_commands_multi_draw_indirect_count
                != 0,
        });
        eprintln!(
            "vk: descriptor-heap generated draw regions enabled={enabled} caps={caps:?}; unsupported layouts keep ordered native draws"
        );
        (feature, caps)
    }
}

pub(super) mod properties {
    //! Capture device limits once, without retaining Vulkan pNext pointers.
    use ash::vk;

    pub(in crate::gpu::logical) fn host_import_alignment(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        available: bool,
    ) -> Option<u64> {
        if !available {
            return None;
        }
        let mut host = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut host);
        unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
        let alignment = host.min_imported_host_pointer_alignment;
        (alignment.is_power_of_two() && usize::try_from(alignment).is_ok()).then_some(alignment)
    }

    pub(in crate::gpu) struct MeshLimits {
        pub task_count: [u32; 3],
        pub task_total: u32,
        pub mesh_count: [u32; 3],
        pub mesh_total: u32,
    }

    pub(in crate::gpu::logical) struct Properties {
        pub subgroup: vk::PhysicalDeviceSubgroupProperties<'static>,
        pub control: vk::PhysicalDeviceSubgroupSizeControlProperties<'static>,
        pub texel: vk::PhysicalDeviceTexelBufferAlignmentProperties<'static>,
        pub mesh: Option<MeshLimits>,
        pub max_readback_size: u64,
    }

    pub(in crate::gpu::logical) fn query(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        has_mesh: bool,
    ) -> Properties {
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut control = vk::PhysicalDeviceSubgroupSizeControlProperties::default();
        let mut texel = vk::PhysicalDeviceTexelBufferAlignmentProperties::default();
        let mut mesh = vk::PhysicalDeviceMeshShaderPropertiesEXT::default();
        let mut maintenance3 = vk::PhysicalDeviceMaintenance3Properties::default();
        let mut maintenance4 = vk::PhysicalDeviceMaintenance4Properties::default();
        {
            let mut properties = vk::PhysicalDeviceProperties2::default()
                .push_next(&mut subgroup)
                .push_next(&mut control)
                .push_next(&mut texel)
                .push_next(&mut maintenance3)
                .push_next(&mut maintenance4);
            if has_mesh {
                properties = properties.push_next(&mut mesh);
            }
            unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
        }
        subgroup.p_next = std::ptr::null_mut();
        control.p_next = std::ptr::null_mut();
        texel.p_next = std::ptr::null_mut();
        Properties {
            subgroup,
            control,
            texel,
            mesh: has_mesh.then_some(MeshLimits {
                task_count: mesh.max_task_work_group_count,
                task_total: mesh.max_task_work_group_total_count,
                mesh_count: mesh.max_mesh_work_group_count,
                mesh_total: mesh.max_mesh_work_group_total_count,
            }),
            max_readback_size: maintenance3
                .max_memory_allocation_size
                .min(maintenance4.max_buffer_size),
        }
    }

    pub(in crate::gpu::logical) fn native_stages(
        queried_core: vk::PhysicalDeviceFeatures,
        mesh_enabled: bool,
        task: bool,
    ) -> vk::ShaderStageFlags {
        let mut native_shader_stages = vk::ShaderStageFlags::VERTEX
            | vk::ShaderStageFlags::FRAGMENT
            | vk::ShaderStageFlags::COMPUTE;
        if queried_core.geometry_shader != 0 {
            native_shader_stages |= vk::ShaderStageFlags::GEOMETRY;
        }
        if queried_core.tessellation_shader != 0 {
            native_shader_stages |= vk::ShaderStageFlags::TESSELLATION_CONTROL
                | vk::ShaderStageFlags::TESSELLATION_EVALUATION;
        }
        if mesh_enabled {
            native_shader_stages |= vk::ShaderStageFlags::MESH_EXT;
        }
        if task {
            native_shader_stages |= vk::ShaderStageFlags::TASK_EXT;
        }
        native_shader_stages
    }
}

pub(super) mod queues {
    //! Host presentation uses a second same-family queue where supported.
    use super::super::{Adapter, Loaded};
    use ash::vk;

    pub(in crate::gpu) struct TextureCompute {
        pub family: u32,
        pub queue: vk::Queue,
        pub access: std::sync::Mutex<()>,
    }

    impl TextureCompute {
        fn new(device: &ash::Device, family: u32) -> Self {
            Self {
                family,
                queue: unsafe { device.get_device_queue(family, 0) },
                access: Default::default(),
            }
        }
    }

    pub(in crate::gpu::logical) struct Plan {
        graphics: u32,
        priorities: Vec<f32>,
        compute: Option<u32>,
    }

    impl Plan {
        pub fn select(loaded: &Loaded, adapter: &Adapter) -> Self {
            let families = unsafe {
                loaded
                    .instance()
                    .get_physical_device_queue_family_properties(adapter.physical)
            };
            let count = families[adapter.family as usize].queue_count.min(2);
            if count == 1 {
                eprintln!(
                    "vk: independent host UI shares the single graphics queue; command ownership remains separate, long guest GPU work can delay host redraws"
                );
            }
            let compute = families.iter().enumerate().find_map(|(index, family)| {
                (family.queue_count != 0
                    && family.queue_flags.contains(vk::QueueFlags::COMPUTE)
                    && !family.queue_flags.intersects(vk::QueueFlags::GRAPHICS))
                .then_some(index as u32)
            });
            Self {
                graphics: adapter.family,
                priorities: vec![1.0; count as usize],
                compute,
            }
        }

        pub fn infos(&self) -> Vec<vk::DeviceQueueCreateInfo<'_>> {
            let mut out = vec![
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(self.graphics)
                    .queue_priorities(&self.priorities),
            ];
            if let Some(compute) = self.compute {
                // Compute queues guarantee (1, 1, 1) image transfer granularity
                // for decoder strips as well as whole-subresource copies.
                out.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(compute)
                        .queue_priorities(&[1.0]),
                );
            }
            out
        }

        pub fn texture(&self, device: &ash::Device) -> Option<TextureCompute> {
            self.compute
                .map(|family| TextureCompute::new(device, family))
        }

        pub fn host(&self, device: &ash::Device) -> vk::Queue {
            unsafe { device.get_device_queue(self.graphics, self.priorities.len() as u32 - 1) }
        }
    }
}

pub(in crate::gpu) mod samplers {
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

    pub(in crate::gpu::logical) struct Features {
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
            query = super::super::policy::select(query, has_custom, &mut custom);
            query = super::super::policy::select(query, has_swizzle, &mut swizzle);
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
}

pub(in crate::gpu) mod vertex_input {
    //! One enabled receipt for dynamic vertex input and core 1.4 instance divisors.
    use ash::vk;

    #[derive(Clone, Copy, Debug)]
    pub struct VertexDivisorCaps {
        pub max_divisor: u32,
        pub nonzero_first_instance: bool,
    }

    pub(in crate::gpu::logical) struct Features {
        dynamic: vk::PhysicalDeviceVertexInputDynamicStateFeaturesEXT<'static>,
        divisor: vk::PhysicalDeviceVertexAttributeDivisorFeaturesKHR<'static>,
        caps: VertexDivisorCaps,
    }

    impl Features {
        pub fn query(
            loaded: &super::super::Loaded,
            adapter: &super::super::Adapter,
            available: bool,
        ) -> Self {
            let mut dynamic = vk::PhysicalDeviceVertexInputDynamicStateFeaturesEXT::default();
            let mut divisor = vk::PhysicalDeviceVertexAttributeDivisorFeaturesKHR::default();
            let mut properties = vk::PhysicalDeviceVertexAttributeDivisorPropertiesKHR::default();
            if available {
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
                nonzero_first_instance: divisors
                    && properties.supports_non_zero_first_instance != 0,
            };
            eprintln!(
                "vk: NVN dynamic vertex input enabled={enabled} divisors={caps:?}; fixed vertex fetch remains the capability fallback"
            );
            Self {
                dynamic: vk::PhysicalDeviceVertexInputDynamicStateFeaturesEXT::default()
                    .vertex_input_dynamic_state(enabled),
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
}

pub(in crate::gpu) mod dynamic_state3 {
    //! Enabled VK_EXT_extended_dynamic_state3 features and topology restriction facts.
    use ash::vk;

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct DynamicState3Caps {
        pub depth_clamp_enable: bool,
        pub polygon_mode: bool,
        pub rasterization_samples: bool,
        pub sample_mask: bool,
        pub alpha_to_coverage_enable: bool,
        pub alpha_to_one_enable: bool,
        pub logic_op_enable: bool,
        pub logic_op: bool,
        pub color_blend_enable: bool,
        pub color_blend_equation: bool,
        pub color_write_mask: bool,
        pub depth_clip_enable: bool,
        pub provoking_vertex_mode: bool,
        pub depth_clip_negative_one_to_one: bool,
        pub primitive_topology_unrestricted: bool,
    }

    impl DynamicState3Caps {
        pub const fn any(self) -> bool {
            self.depth_clamp_enable
                || self.polygon_mode
                || self.rasterization_samples
                || self.sample_mask
                || self.alpha_to_coverage_enable
                || self.alpha_to_one_enable
                || self.logic_op_enable
                || self.color_blend_enable
                || self.color_blend_equation
                || self.color_write_mask
                || self.depth_clip_enable
                || self.provoking_vertex_mode
                || self.depth_clip_negative_one_to_one
        }

        /// Dynamic color blend requires the complete enable + equation + write-mask bundle.
        pub const fn dynamic_color_blend(self) -> bool {
            self.color_blend_enable && self.color_blend_equation && self.color_write_mask
        }
    }

    pub(in crate::gpu::logical) struct Features {
        features: vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT<'static>,
        caps: DynamicState3Caps,
    }

    impl Features {
        pub fn query(
            loaded: &super::super::Loaded,
            adapter: &super::super::Adapter,
            available: bool,
            provoking_last: bool,
            depth_clip_control: bool,
            dynamic_logic_op: bool,
        ) -> Self {
            let mut queried = vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT::default();
            let mut props = vk::PhysicalDeviceExtendedDynamicState3PropertiesEXT::default();
            if available {
                unsafe {
                    loaded.instance().get_physical_device_features2(
                        adapter.physical,
                        &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut queried),
                    );
                    loaded.instance().get_physical_device_properties2(
                        adapter.physical,
                        &mut vk::PhysicalDeviceProperties2::default().push_next(&mut props),
                    );
                }
            }
            let color_bundle = available
                && queried.extended_dynamic_state3_color_blend_enable != 0
                && queried.extended_dynamic_state3_color_blend_equation != 0
                && queried.extended_dynamic_state3_color_write_mask != 0;
            let caps = DynamicState3Caps {
                depth_clamp_enable: available
                    && queried.extended_dynamic_state3_depth_clamp_enable != 0,
                polygon_mode: available && queried.extended_dynamic_state3_polygon_mode != 0,
                rasterization_samples: available
                    && queried.extended_dynamic_state3_rasterization_samples != 0,
                sample_mask: available && queried.extended_dynamic_state3_sample_mask != 0,
                alpha_to_coverage_enable: available
                    && queried.extended_dynamic_state3_alpha_to_coverage_enable != 0,
                alpha_to_one_enable: available
                    && queried.extended_dynamic_state3_alpha_to_one_enable != 0,
                logic_op_enable: available && queried.extended_dynamic_state3_logic_op_enable != 0,
                logic_op: dynamic_logic_op,
                color_blend_enable: color_bundle,
                color_blend_equation: color_bundle,
                color_write_mask: color_bundle,
                depth_clip_enable: available
                    && queried.extended_dynamic_state3_depth_clip_enable != 0,
                provoking_vertex_mode: available
                    && provoking_last
                    && queried.extended_dynamic_state3_provoking_vertex_mode != 0,
                depth_clip_negative_one_to_one: available
                    && depth_clip_control
                    && queried.extended_dynamic_state3_depth_clip_negative_one_to_one != 0,
                primitive_topology_unrestricted: available
                    && props.dynamic_primitive_topology_unrestricted != 0,
            };
            eprintln!(
                "vk: VK_EXT_extended_dynamic_state3 enabled={} caps={caps:?}; unsupported states remain baked in graphics PSOs",
                caps.any()
            );
            let features = vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT::default()
                .extended_dynamic_state3_depth_clamp_enable(caps.depth_clamp_enable)
                .extended_dynamic_state3_polygon_mode(caps.polygon_mode)
                .extended_dynamic_state3_rasterization_samples(caps.rasterization_samples)
                .extended_dynamic_state3_sample_mask(caps.sample_mask)
                .extended_dynamic_state3_alpha_to_coverage_enable(caps.alpha_to_coverage_enable)
                .extended_dynamic_state3_alpha_to_one_enable(caps.alpha_to_one_enable)
                .extended_dynamic_state3_logic_op_enable(caps.logic_op_enable)
                .extended_dynamic_state3_color_blend_enable(caps.color_blend_enable)
                .extended_dynamic_state3_color_blend_equation(caps.color_blend_equation)
                .extended_dynamic_state3_color_write_mask(caps.color_write_mask)
                .extended_dynamic_state3_depth_clip_enable(caps.depth_clip_enable)
                .extended_dynamic_state3_provoking_vertex_mode(caps.provoking_vertex_mode)
                .extended_dynamic_state3_depth_clip_negative_one_to_one(
                    caps.depth_clip_negative_one_to_one,
                );
            Self { features, caps }
        }

        pub fn enabled(&self) -> bool {
            self.caps.any()
        }

        pub fn caps(&self) -> DynamicState3Caps {
            self.caps
        }

        pub fn enable<'a>(
            &'a mut self,
            features: vk::PhysicalDeviceFeatures2<'a>,
        ) -> vk::PhysicalDeviceFeatures2<'a> {
            if self.enabled() {
                features.push_next(&mut self.features)
            } else {
                features
            }
        }
    }
}
