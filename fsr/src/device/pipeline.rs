//! Compute pass layouts, pipelines, and their teardown.

use ash::vk;

use super::PassGpu;
use crate::error::Error;

pub(super) fn linear_sampler(device: &ash::Device) -> Result<vk::Sampler, Error> {
    let info = vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .max_lod(vk::LOD_CLAMP_NONE);
    unsafe { device.create_sampler(&info, None) }
        .map_err(|err| Error::Vulkan("vkCreateSampler", err.as_raw()))
}

pub(crate) fn pass_pipeline(
    device: &ash::Device,
    name: &'static str,
    words: &[u32],
    reflection: &crate::reflect::Reflection,
    sampler: vk::Sampler,
    observer: Option<&dyn super::ComputeObserver>,
) -> Result<PassGpu, Error> {
    let mut layouts = Vec::new();
    for binding in &reflection.bindings {
        let mut layout = vk::DescriptorSetLayoutBinding::default()
            .binding(binding.binding)
            .descriptor_type(binding.kind)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE);
        if binding.kind == vk::DescriptorType::SAMPLER {
            layout = layout.immutable_samplers(std::slice::from_ref(&sampler));
        }
        layouts.push(layout);
    }
    let set_info = vk::DescriptorSetLayoutCreateInfo::default()
        .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
        .bindings(&layouts);
    let set_layout = unsafe { device.create_descriptor_set_layout(&set_info, None) }
        .map_err(|err| Error::Vulkan("vkCreateDescriptorSetLayout", err.as_raw()))?;
    let pipe_info =
        vk::PipelineLayoutCreateInfo::default().set_layouts(std::slice::from_ref(&set_layout));
    let layout = match unsafe { device.create_pipeline_layout(&pipe_info, None) } {
        Ok(layout) => layout,
        Err(err) => {
            unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
            return Err(Error::Vulkan("vkCreatePipelineLayout", err.as_raw()));
        }
    };
    let module_info = vk::ShaderModuleCreateInfo::default().code(words);
    let module = match unsafe { device.create_shader_module(&module_info, None) } {
        Ok(module) => module,
        Err(err) => {
            unsafe {
                device.destroy_pipeline_layout(layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
            }
            return Err(Error::Vulkan("vkCreateShaderModule", err.as_raw()));
        }
    };
    let entry = std::ffi::CString::new(reflection.entry.as_str())
        .map_err(|_| Error::Assets(format!("{name}: entry point")))?;
    let stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::COMPUTE)
        .module(module)
        .name(entry.as_c_str());
    let pipe = vk::ComputePipelineCreateInfo::default()
        .flags(if observer.is_some() {
            vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR
        } else {
            vk::PipelineCreateFlags::empty()
        })
        .stage(stage)
        .layout(layout);
    let result =
        unsafe { device.create_compute_pipelines(vk::PipelineCache::null(), &[pipe], None) };
    unsafe { device.destroy_shader_module(module, None) };
    let pipeline = match result {
        Ok(pipelines) => pipelines.into_iter().next().unwrap_or(vk::Pipeline::null()),
        Err((_, err)) => {
            unsafe {
                device.destroy_pipeline_layout(layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
            }
            return Err(Error::Vulkan("vkCreateComputePipelines", err.as_raw()));
        }
    };
    if pipeline == vk::Pipeline::null() {
        return Err(Error::Vulkan("vkCreateComputePipelines", -1));
    }
    if let Some(observer) = observer {
        observer.installed(name, pipeline, words);
    }
    Ok(PassGpu {
        name,
        pipeline,
        layout,
        set_layout,
        bindings: reflection.bindings.clone(),
        local_x: reflection.local_size[0],
    })
}

pub(super) fn destroy_passes(device: &ash::Device, passes: &[PassGpu]) {
    for pass in passes {
        unsafe {
            device.destroy_pipeline(pass.pipeline, None);
            device.destroy_pipeline_layout(pass.layout, None);
            device.destroy_descriptor_set_layout(pass.set_layout, None);
        }
    }
}
