//! Compute pipelines and completion-slotted immutable descriptor sets.
use crate::Error;
use ash::vk;

pub(super) struct Pass {
    device: ash::Device,
    descriptors: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    shader: vk::ShaderModule,
}

impl Pass {
    pub fn new(
        device: &ash::Device,
        capture: Option<super::super::super::graphics::DeviceComputeCapture<'_>>,
        bytes: &[u8],
        types: &[vk::DescriptorType],
        push_bytes: u32,
        count: u32,
    ) -> Result<Self, Error> {
        let mut result = Self {
            device: device.clone(),
            descriptors: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            shader: vk::ShaderModule::null(),
        };
        let bindings: Vec<_> = types
            .iter()
            .enumerate()
            .map(|(binding, &ty)| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding as u32)
                    .descriptor_type(ty)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        unsafe {
            result.descriptors = device
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .map_err(|e| descriptor_error("scene descriptor layout", e))?;
            let layouts = [result.descriptors];
            let ranges = [vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::COMPUTE,
                offset: 0,
                size: push_bytes,
            }];
            let mut info = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts);
            if push_bytes != 0 {
                info = info.push_constant_ranges(&ranges);
            }
            result.layout = device
                .create_pipeline_layout(&info, None)
                .map_err(|_| Error::Pipeline)?;
            let words =
                ash::util::read_spv(&mut std::io::Cursor::new(bytes)).map_err(|_| Error::Shader)?;
            result.shader = device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
                .map_err(|_| Error::Shader)?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(result.shader)
                .name(c"main");
            match device.create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .flags(capture.map_or(vk::PipelineCreateFlags::empty(), |c| c.flags()))
                    .stage(stage)
                    .layout(result.layout)],
                None,
            ) {
                Ok(pipelines) => result.pipeline = pipelines[0],
                Err((pipelines, error)) => {
                    for pipeline in pipelines {
                        device.destroy_pipeline(pipeline, None);
                    }
                    return Err(Error::PipelineCreate {
                        result: error.as_raw(),
                    });
                }
            }
            if let Some(capture) = capture {
                capture.complete(
                    result.pipeline,
                    &super::super::super::graphics::DeviceShaderStage {
                        stage: vk::ShaderStageFlags::COMPUTE,
                        spirv: &words,
                        specialization: &[],
                        subgroup32: false,
                        full_subgroups: false,
                    },
                );
            }
            device.destroy_shader_module(result.shader, None);
            result.shader = vk::ShaderModule::null();
            let mut sizes: Vec<vk::DescriptorPoolSize> = Vec::new();
            for &ty in types {
                if let Some(size) = sizes.iter_mut().find(|size| size.ty == ty) {
                    size.descriptor_count += count;
                } else {
                    sizes.push(vk::DescriptorPoolSize {
                        ty,
                        descriptor_count: count,
                    });
                }
            }
            result.pool = device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(count)
                        .pool_sizes(&sizes),
                    None,
                )
                .map_err(|e| descriptor_error("scene descriptor pool", e))?;
            let layouts = vec![result.descriptors; count as usize];
            result.sets = device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(result.pool)
                        .set_layouts(&layouts),
                )
                .map_err(|e| descriptor_error("scene descriptor sets", e))?;
        }
        Ok(result)
    }

    // Sets for this slot cannot still be pending: the scene owner proves completion before record.
    pub fn bind(
        &self,
        command: vk::CommandBuffer,
        index: usize,
        sampler: vk::Sampler,
        inputs: &[vk::ImageView],
        outputs: &[vk::ImageView],
        uniform: Option<vk::DescriptorBufferInfo>,
    ) {
        let set = self.sets[index];
        let mut images = [vk::DescriptorImageInfo::default(); 6];
        for (binding, &view) in inputs.iter().enumerate() {
            images[binding] = vk::DescriptorImageInfo {
                sampler,
                image_view: view,
                image_layout: vk::ImageLayout::GENERAL,
            };
        }
        for (binding, &view) in outputs.iter().enumerate() {
            images[inputs.len() + binding] = vk::DescriptorImageInfo {
                sampler: vk::Sampler::null(),
                image_view: view,
                image_layout: vk::ImageLayout::GENERAL,
            };
        }
        let image_count = inputs.len() + outputs.len();
        let mut writes = [vk::WriteDescriptorSet::default(); 7];
        for (binding, image) in images[..image_count].iter().enumerate() {
            writes[binding] = vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding as u32)
                .descriptor_type(if binding < inputs.len() {
                    vk::DescriptorType::COMBINED_IMAGE_SAMPLER
                } else {
                    vk::DescriptorType::STORAGE_IMAGE
                })
                .image_info(std::slice::from_ref(image));
        }
        if let Some(info) = uniform.as_ref() {
            writes[image_count] = vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(image_count as u32)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(std::slice::from_ref(info));
        }
        unsafe {
            self.device.update_descriptor_sets(
                &writes[..image_count + usize::from(uniform.is_some())],
                &[],
            );
            self.device
                .cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.device.cmd_bind_descriptor_sets(
                command,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[set],
                &[],
            );
        }
    }
}

fn descriptor_error(operation: &'static str, error: vk::Result) -> Error {
    Error::DescriptorAllocation {
        operation,
        result: error.as_raw(),
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_shader_module(self.shader, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptors, None);
        }
    }
}
