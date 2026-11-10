//! Logical device, queue, and command pool.

use ash::vk;

use super::adapter::Adapter;
use super::instance::Loaded;
use crate::error::Error;

pub(super) struct Logical {
    pub(super) device: ash::Device,
    pub(super) queue: vk::Queue,
    pub(super) family: u32,
    pub(super) pool: vk::CommandPool,
    pub(super) swapchain: ash::khr::swapchain::Device,
    pub(super) view_2d: bool,
    pub(super) provoking_last: bool,
    pub(super) mesh: Option<ash::ext::mesh_shader::Device>,
    pub(super) task: bool,
    pub(super) draw_indirect_count: bool,
    pub(super) draw_indirect_first_instance: bool,
    pub(super) index_type_uint8: bool,
    pub(super) depth_clip_control: bool,
    pub(super) calibrated_timestamps: bool,
    pub(super) host_import: Option<ash::ext::external_memory_host::Device>,
    pub(super) host_import_alignment: Option<u64>,
    pub(super) cooperative_matrix: bool,
}

impl Logical {
    pub(super) fn open(loaded: &Loaded, adapter: &Adapter) -> Result<Self, Error> {
        let available = unsafe {
            loaded
                .instance()
                .enumerate_device_extension_properties(adapter.physical)
        }
        .map_err(open_err)?;
        let has = |name: &std::ffi::CStr| {
            available.iter().any(|extension| unsafe { std::ffi::CStr::from_ptr(extension.extension_name.as_ptr()) } == name)
        };
        let mut provoking = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default();
        let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default();
        let mut clip = vk::PhysicalDeviceDepthClipControlFeaturesEXT::default();
        // The instance targets Vulkan 1.3; uint8 indices are not core until 1.4.
        let mut index8 = vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default();
        let has_index8 = has(ash::ext::index_type_uint8::NAME);
        let mut supported12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut supported13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
        let has_matrix = has(ash::khr::cooperative_matrix::NAME);
        let mut query = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut supported12)
            .push_next(&mut supported13);
        if has_matrix {
            query = query.push_next(&mut matrix);
        }
        let has_provoking = has(ash::ext::provoking_vertex::NAME);
        let has_mesh = has(ash::ext::mesh_shader::NAME);
        let has_clip = has(ash::ext::depth_clip_control::NAME);
        let calibrated_timestamps = has(ash::ext::calibrated_timestamps::NAME);
        let host_import_alignment = if has(ash::ext::external_memory_host::NAME) {
            let mut host = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut host);
            unsafe {
                loaded
                    .instance()
                    .get_physical_device_properties2(adapter.physical, &mut properties)
            };
            let alignment = host.min_imported_host_pointer_alignment;
            (alignment.is_power_of_two() && usize::try_from(alignment).is_ok()).then_some(alignment)
        } else {
            None
        };
        eprintln!("vk host import: alignment={host_import_alignment:?}");
        if has_provoking {
            query = query.push_next(&mut provoking);
        }
        if has_mesh {
            query = query.push_next(&mut mesh);
        }
        if has_clip {
            query = query.push_next(&mut clip);
        }
        if has_index8 {
            query = query.push_next(&mut index8);
        }
        unsafe {
            loaded
                .instance()
                .get_physical_device_features2(adapter.physical, &mut query)
        };
        let provoking_last = has_provoking && provoking.provoking_vertex_last != 0;
        let mesh_enabled = has_mesh && mesh.mesh_shader != 0;
        let task = mesh_enabled && mesh.task_shader != 0;
        let depth_clip_control = has_clip && clip.depth_clip_control != 0;
        let index_type_uint8 = has_index8 && index8.index_type_uint8 != 0;
        if index_type_uint8 {
            eprintln!("vk: native uint8 indices enabled (restart index 0xff)");
        } else {
            eprintln!("vk: native uint8 indices unavailable; NVN uses CPU uint16 widening");
        }
        let cooperative_matrix = has_matrix
            && matrix.cooperative_matrix != 0
            && super::cooperative::compatible(loaded, adapter, &supported12, &supported13);
        if cooperative_matrix {
            eprintln!(
                "vk: native F16 cooperative matrix enabled (16x16x16, full subgroup 32); hardware accumulation order is not bit-identical to software FMA"
            );
        } else {
            eprintln!(
                "vk: native F16 cooperative matrix unavailable; using software matrix lowering"
            );
        }
        let mut extensions = vec![ash::khr::swapchain::NAME.as_ptr()];
        if index_type_uint8 {
            extensions.push(ash::ext::index_type_uint8::NAME.as_ptr());
        }
        if cooperative_matrix {
            extensions.push(ash::khr::cooperative_matrix::NAME.as_ptr());
        }
        if host_import_alignment.is_some() {
            extensions.push(ash::ext::external_memory_host::NAME.as_ptr());
        }
        if calibrated_timestamps {
            extensions.push(ash::ext::calibrated_timestamps::NAME.as_ptr());
        }
        if provoking_last {
            extensions.push(ash::ext::provoking_vertex::NAME.as_ptr());
        }
        if mesh_enabled {
            extensions.push(ash::ext::mesh_shader::NAME.as_ptr());
        }
        if depth_clip_control {
            extensions.push(ash::ext::depth_clip_control::NAME.as_ptr());
        }
        if adapter.view_2d {
            extensions.push(ash::ext::image_2d_view_of_3d::NAME.as_ptr());
        }
        let mut rendering = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true)
            .subgroup_size_control(cooperative_matrix)
            .compute_full_subgroups(cooperative_matrix);
        let mut timeline = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .draw_indirect_count(supported12.draw_indirect_count != 0)
            .shader_float16(supported12.shader_float16 != 0)
            .vulkan_memory_model(cooperative_matrix)
            .vulkan_memory_model_device_scope(cooperative_matrix)
            .shader_int8(supported12.shader_int8 != 0)
            .storage_buffer8_bit_access(supported12.storage_buffer8_bit_access != 0)
            .uniform_and_storage_buffer8_bit_access(
                supported12.uniform_and_storage_buffer8_bit_access != 0,
            )
            .shader_output_viewport_index(supported12.shader_output_viewport_index != 0)
            .shader_output_layer(supported12.shader_output_layer != 0);
        let mut provoking = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default()
            .provoking_vertex_last(provoking_last);
        let mut mesh_features = vk::PhysicalDeviceMeshShaderFeaturesEXT::default()
            .mesh_shader(mesh_enabled)
            .task_shader(task);
        let mut clip = vk::PhysicalDeviceDepthClipControlFeaturesEXT::default()
            .depth_clip_control(depth_clip_control);
        let mut index8 = vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default()
            .index_type_uint8(index_type_uint8);
        let mut view = vk::PhysicalDeviceImage2DViewOf3DFeaturesEXT::default()
            .image2_d_view_of3_d(true)
            .sampler2_d_view_of3_d(true);
        let supported = unsafe {
            loaded
                .instance()
                .get_physical_device_features(adapter.physical)
        };
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .features(supported)
            .push_next(&mut rendering)
            .push_next(&mut timeline);
        let mut matrix_features = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default()
            .cooperative_matrix(cooperative_matrix);
        if cooperative_matrix {
            features = features.push_next(&mut matrix_features);
        }
        if adapter.view_2d {
            features = features.push_next(&mut view);
        }
        if provoking_last {
            features = features.push_next(&mut provoking);
        }
        if mesh_enabled {
            features = features.push_next(&mut mesh_features);
        }
        if depth_clip_control {
            features = features.push_next(&mut clip);
        }
        if index_type_uint8 {
            features = features.push_next(&mut index8);
        }
        let priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(adapter.family)
            .queue_priorities(&priorities);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_info))
            .enabled_extension_names(&extensions)
            .push_next(&mut features);
        let device = unsafe {
            loaded
                .instance()
                .create_device(adapter.physical, &info, None)
        }
        .map_err(open_err)?;
        let queue = unsafe { device.get_device_queue(adapter.family, 0) };
        let pool = command_pool(&device, adapter.family)?;
        let swapchain = ash::khr::swapchain::Device::new(loaded.instance(), &device);
        let host_import = host_import_alignment
            .map(|_| ash::ext::external_memory_host::Device::new(loaded.instance(), &device));
        let mesh =
            mesh_enabled.then(|| ash::ext::mesh_shader::Device::new(loaded.instance(), &device));
        Ok(Self {
            device,
            queue,
            family: adapter.family,
            pool,
            swapchain,
            view_2d: adapter.view_2d,
            provoking_last,
            mesh,
            task,
            draw_indirect_count: supported12.draw_indirect_count != 0,
            draw_indirect_first_instance: supported.draw_indirect_first_instance != 0,
            index_type_uint8,
            depth_clip_control,
            calibrated_timestamps,
            host_import,
            host_import_alignment,
            cooperative_matrix,
        })
    }

    pub(super) fn destroy(&self) {
        unsafe {
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}

fn command_pool(device: &ash::Device, family: u32) -> Result<vk::CommandPool, Error> {
    let info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    unsafe { device.create_command_pool(&info, None) }.map_err(open_err)
}

fn open_err(result: vk::Result) -> Error {
    eprintln!("vk logical device: {result:?}");
    Error::Device
}
