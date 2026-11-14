//! Capture device limits once, without retaining Vulkan pNext pointers.
use ash::vk;

pub(super) fn host_import_alignment(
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

pub(super) struct Properties {
    pub subgroup: vk::PhysicalDeviceSubgroupProperties<'static>,
    pub control: vk::PhysicalDeviceSubgroupSizeControlProperties<'static>,
    pub texel: vk::PhysicalDeviceTexelBufferAlignmentProperties<'static>,
    pub mesh: Option<MeshLimits>,
    pub max_readback_size: u64,
}

pub(super) fn query(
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

pub(super) fn native_stages(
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
