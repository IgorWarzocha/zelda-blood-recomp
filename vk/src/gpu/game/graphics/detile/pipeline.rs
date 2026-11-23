use super::Detiler;
use crate::Error;
use ash::vk;

impl Detiler {
    pub(in crate::gpu::game::graphics) fn prepare(
        &mut self,
        device: &ash::Device,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        capture: Option<super::super::DeviceComputeCapture<'_>>,
    ) -> Result<(), Error> {
        if self.pipeline != vk::Pipeline::null() {
            return Ok(());
        }
        let result = (|| {
            let bindings: Vec<_> = (0..2)
                .map(|binding| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::COMPUTE)
                })
                .collect();
            self.descriptors = unsafe {
                device.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
            }
            .map_err(|_| Error::Pipeline)?;
            self.layout = unsafe {
                device.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&[self.descriptors])
                        .push_constant_ranges(&[vk::PushConstantRange::default()
                            .stage_flags(vk::ShaderStageFlags::COMPUTE)
                            .size(56)]),
                    None,
                )
            }
            .map_err(|_| Error::Pipeline)?;
            let words: Vec<_> = include_bytes!("detile.comp.spv")
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let module = unsafe {
                device
                    .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
            }
            .map_err(|_| Error::Shader)?;
            let info = vk::ComputePipelineCreateInfo::default()
                .flags(capture.map_or(vk::PipelineCreateFlags::empty(), |c| c.flags()))
                .layout(self.layout)
                .stage(
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::COMPUTE)
                        .module(module)
                        .name(c"main"),
                );
            let pipelines = cache.utility(device).create_compute(device, &[info]);
            unsafe { device.destroy_shader_module(module, None) };
            self.pipeline = match pipelines {
                Ok(pipelines) => pipelines[0],
                Err((pipelines, _)) => {
                    for pipeline in pipelines {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    return Err(Error::Pipeline);
                }
            };
            if let Some(capture) = capture {
                capture.complete(
                    self.pipeline,
                    &super::super::DeviceShaderStage {
                        stage: vk::ShaderStageFlags::COMPUTE,
                        spirv: &words,
                        specialization: &[],
                        subgroup32: false,
                        full_subgroups: false,
                    },
                );
            }
            Ok(())
        })();
        if result.is_err() {
            self.destroy(device);
        }
        result
    }
}
