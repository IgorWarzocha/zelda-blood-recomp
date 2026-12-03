use crate::Error;
use ash::vk;

#[derive(Default)]
pub(in super::super) struct Converter {
    pub(super) pipeline: vk::Pipeline,
    pub(super) layout: vk::PipelineLayout,
    pub(super) descriptors: vk::DescriptorSetLayout,
}

impl Converter {
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        unsafe {
            if self.pipeline != vk::Pipeline::null() {
                device.destroy_pipeline(self.pipeline, None);
                self.pipeline = vk::Pipeline::null();
            }
            if self.layout != vk::PipelineLayout::null() {
                device.destroy_pipeline_layout(self.layout, None);
                self.layout = vk::PipelineLayout::null();
            }
            if self.descriptors != vk::DescriptorSetLayout::null() {
                device.destroy_descriptor_set_layout(self.descriptors, None);
                self.descriptors = vk::DescriptorSetLayout::null();
            }
        }
    }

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
            let bindings = [
                vk::DescriptorType::SAMPLED_IMAGE,
                vk::DescriptorType::STORAGE_IMAGE,
            ]
            .into_iter()
            .enumerate()
            .map(|(i, kind)| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i as u32)
                    .descriptor_type(kind)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect::<Vec<_>>();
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
                            .size(super::kernel::Parameters::BYTES as u32)]),
                    None,
                )
            }
            .map_err(|_| Error::Pipeline)?;
            let words: Vec<_> = include_bytes!("lookup.comp.spv")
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
            let result = cache.utility(device).create_compute(device, &[info], None);
            unsafe { device.destroy_shader_module(module, None) };
            self.pipeline = match result {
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
