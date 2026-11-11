use super::graphics::DescriptorBinding;
use crate::Error;
use ash::vk;

pub(super) struct Program {
    pub(super) pipeline: vk::Pipeline,
    pub(super) layout: vk::PipelineLayout,
    pub(super) set_layout: vk::DescriptorSetLayout,
    pub(super) bindings: Vec<DescriptorBinding>,
}

impl Program {
    pub(super) fn create(
        device: &ash::Device,
        cache: &super::super::pipeline_cache::PipelineCache,
        words: &[u32],
        bindings: &[DescriptorBinding],
        pin_subgroup32: bool,
        cooperative_matrix: bool,
    ) -> Result<Self, Error> {
        if words.first() != Some(&0x07230203) {
            return Err(Error::Shader);
        }
        let mut sorted = bindings.to_vec();
        sorted.sort_by_key(|binding| binding.binding);
        if sorted.iter().any(|binding| binding.count == 0)
            || sorted
                .windows(2)
                .any(|pair| pair[0].binding == pair[1].binding)
        {
            return Err(Error::Pipeline);
        }
        let bindings_vk: Vec<_> = sorted
            .iter()
            .map(|binding| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding.binding)
                    .descriptor_type(binding.kind)
                    .descriptor_count(binding.count)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings_vk);
        let set_layout = unsafe { device.create_descriptor_set_layout(&info, None) }
            .map_err(|_| Error::Pipeline)?;
        let layout_info =
            vk::PipelineLayoutCreateInfo::default().set_layouts(std::slice::from_ref(&set_layout));
        let layout = match unsafe { device.create_pipeline_layout(&layout_info, None) } {
            Ok(layout) => layout,
            Err(_) => {
                unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                return Err(Error::Pipeline);
            }
        };
        let module = match unsafe {
            device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(words), None)
        } {
            Ok(module) => module,
            Err(_) => {
                unsafe {
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(Error::Shader);
            }
        };
        let mut subgroup = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default()
            .required_subgroup_size(32);
        let mut stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main");
        if pin_subgroup32 {
            stage = stage.push_next(&mut subgroup);
        }
        if cooperative_matrix {
            stage = stage.flags(vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS);
        }
        let info = vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(layout);
        let result = cache.create_compute(device, &[info]);
        unsafe { device.destroy_shader_module(module, None) };
        match result {
            Ok(pipelines) => Ok(Self {
                pipeline: pipelines[0],
                layout,
                set_layout,
                bindings: sorted,
            }),
            Err((pipelines, _)) => {
                unsafe {
                    for pipeline in pipelines {
                        device.destroy_pipeline(pipeline, None);
                    }
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                Err(Error::Pipeline)
            }
        }
    }

    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
