//! Capability-selected shader code ownership for a synchronous pipeline create.
use ash::vk;

pub(super) struct ShaderModule<'a> {
    device: &'a ash::Device,
    handle: vk::ShaderModule,
    code: vk::ShaderModuleCreateInfo<'a>,
}

impl<'a> ShaderModule<'a> {
    pub(super) fn new(
        device: &'a ash::Device,
        words: &'a [u32],
        maintenance5: bool,
    ) -> Result<Self, vk::Result> {
        use std::sync::atomic::{AtomicU8, Ordering};
        static REPORTED: AtomicU8 = AtomicU8::new(0);
        let bit = if maintenance5 { 1 } else { 2 };
        if REPORTED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
            eprintln!(
                "vk.pipeline inline_shader_code={maintenance5}; enabled maintenance5 uses borrowed SPIR-V, other devices retain owned shader modules"
            );
        }
        let code = vk::ShaderModuleCreateInfo::default().code(words);
        let handle = if maintenance5 {
            vk::ShaderModule::null()
        } else {
            unsafe { device.create_shader_module(&code, None) }?
        };
        Ok(Self {
            device,
            handle,
            code,
        })
    }

    pub(super) fn stage(
        &mut self,
        stage: vk::ShaderStageFlags,
    ) -> vk::PipelineShaderStageCreateInfo<'_> {
        let info = vk::PipelineShaderStageCreateInfo::default()
            .stage(stage)
            .module(self.handle)
            .name(c"main");
        if self.handle == vk::ShaderModule::null() {
            // The borrowed words and this pNext node outlive the create call.
            // Additional stage extensions must be chained onto this result.
            info.push_next(&mut self.code)
        } else {
            info
        }
    }
}

impl Drop for ShaderModule<'_> {
    fn drop(&mut self) {
        if self.handle != vk::ShaderModule::null() {
            unsafe { self.device.destroy_shader_module(self.handle, None) };
        }
    }
}
