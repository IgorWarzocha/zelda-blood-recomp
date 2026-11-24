//! Enabled extension names are one immutable device-creation product.
pub(super) struct Enabled {
    pub dynamic_texture_offsets: bool,
    pub maintenance10: bool,
    pub fault_reporting: bool,
    pub maintenance5_enabled: bool,
    pub native_graphics: bool,
    pub shader_stencil_export: bool,
    pub capture: bool,
    pub memory_budget: bool,
    pub null_descriptor: bool,
    pub attachment_feedback: bool,
    pub index_type_uint8: bool,
    pub cooperative_matrix: bool,
    pub host_import: bool,
    pub dma_buf_storage: bool,
    pub calibrated_timestamps: bool,
    pub provoking_last: bool,
    pub mesh: bool,
    pub conditional_rendering: bool,
    pub depth_clip_control: bool,
    pub view_2d: bool,
    pub dynamic_output: bool,
    pub dynamic_vertex_input: bool,
    pub shading_rate: bool,
    pub generated_commands: bool,
}
impl Enabled {
    pub(super) fn names(self) -> Vec<*const std::ffi::c_char> {
        [
            (true, ash::khr::swapchain::NAME),
            (self.dynamic_texture_offsets, crate::gpu::maintenance8::NAME),
            (self.maintenance10, super::depth_copy::NAME),
            (self.fault_reporting, crate::gpu::device_fault::NAME),
            (
                self.maintenance5_enabled || self.native_graphics,
                ash::khr::maintenance5::NAME,
            ),
            (self.shader_stencil_export, c"VK_EXT_shader_stencil_export"),
            (self.capture, ash::khr::pipeline_executable_properties::NAME),
            (self.memory_budget, ash::ext::memory_budget::NAME),
            (self.null_descriptor, ash::ext::robustness2::NAME),
            (
                self.attachment_feedback,
                ash::ext::attachment_feedback_loop_layout::NAME,
            ),
            (self.index_type_uint8, ash::ext::index_type_uint8::NAME),
            (self.cooperative_matrix, ash::khr::cooperative_matrix::NAME),
            (self.host_import, ash::ext::external_memory_host::NAME),
            (self.dma_buf_storage, ash::khr::external_memory_fd::NAME),
            (
                self.dma_buf_storage,
                ash::ext::external_memory_dma_buf::NAME,
            ),
            (
                self.calibrated_timestamps,
                ash::ext::calibrated_timestamps::NAME,
            ),
            (self.provoking_last, ash::ext::provoking_vertex::NAME),
            (self.mesh, ash::ext::mesh_shader::NAME),
            (
                self.conditional_rendering,
                ash::ext::conditional_rendering::NAME,
            ),
            (self.depth_clip_control, ash::ext::depth_clip_control::NAME),
            (self.view_2d, ash::ext::image_2d_view_of_3d::NAME),
            (self.native_graphics, crate::gpu::descriptor_heap::NAME),
            (
                self.native_graphics,
                ash::ext::graphics_pipeline_library::NAME,
            ),
            (self.native_graphics, ash::khr::pipeline_library::NAME),
            (
                self.native_graphics,
                ash::ext::extended_dynamic_state3::NAME,
            ),
            (self.dynamic_output, ash::ext::extended_dynamic_state2::NAME),
            (
                self.dynamic_vertex_input,
                ash::ext::vertex_input_dynamic_state::NAME,
            ),
            (self.shading_rate, ash::khr::fragment_shading_rate::NAME),
            (self.generated_commands, super::generated::NAME),
        ]
        .into_iter()
        .filter_map(|(enabled, name)| enabled.then_some(name.as_ptr()))
        .collect()
    }
}

pub(super) struct Available(Vec<ash::vk::ExtensionProperties>);
impl Available {
    pub fn query(
        instance: &ash::Instance,
        physical: ash::vk::PhysicalDevice,
    ) -> Result<Self, crate::Error> {
        unsafe { instance.enumerate_device_extension_properties(physical) }
            .map(Self)
            .map_err(super::open_err)
    }

    pub fn has(&self, name: &std::ffi::CStr) -> bool {
        self.0.iter().any(|extension| unsafe {
            std::ffi::CStr::from_ptr(extension.extension_name.as_ptr()) == name
        })
    }
}
