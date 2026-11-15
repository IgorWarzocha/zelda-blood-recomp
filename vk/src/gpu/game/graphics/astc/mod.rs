//! Dedicated ASTC LDR decode, independent of guest compute pipelines.
//! Sources, precompiled shader provenance and MIT terms are in LICENSE.
mod pipeline;
mod record;
mod resources;
mod tables;
mod upload;

use ash::vk;

#[derive(Default)]
pub(in super::super) struct Decoder {
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    descriptors: vk::DescriptorSetLayout,
    // Queue-ordered resident uploads reuse one decoder workspace. Teardown is
    // device-idle; growth retires the previous workspace through submission.
    workspace: Option<resources::Resources>,
    stats: record::Stats,
}

impl Decoder {
    // Graphics teardown runs only once the device has become idle.
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        if let Some(workspace) = self.workspace.take() {
            workspace.destroy(device);
        }
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.descriptors, None);
        }
        *self = Self::default();
    }
}
