//! Graphics and compute pipelines.

use ash::vk;

use super::shader::Shaders;
use crate::error::Error;

pub(super) struct Pipelines {
    pub(super) graphics_layout: vk::PipelineLayout,
    pub(super) graphics: vk::Pipeline,
    pub(super) compute_layout: vk::PipelineLayout,
    pub(super) compute: vk::Pipeline,
    pub(super) set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    pub(super) set: vk::DescriptorSet,
    pub(super) format: vk::Format,
}

impl Pipelines {
    pub(super) fn create(
        device: &ash::Device,
        shaders: &Shaders,
        stamp: vk::Buffer,
        format: vk::Format,
    ) -> Result<Self, Error> {
        let graphics_layout = layout(device, &[])?;
        let graphics = graphics_pipeline(device, shaders, graphics_layout, format)?;
        let (set_layout, compute_layout, pool, set) = compute_resources(device, stamp)?;
        let compute = match compute_pipeline(device, shaders, compute_layout) {
            Ok(pipeline) => pipeline,
            Err(err) => {
                destroy_compute(device, compute_layout, set_layout, pool);
                unsafe { device.destroy_pipeline(graphics, None) };
                unsafe { device.destroy_pipeline_layout(graphics_layout, None) };
                return Err(err);
            }
        };
        Ok(Self {
            graphics_layout,
            graphics,
            compute_layout,
            compute,
            set_layout,
            pool,
            set,
            format,
        })
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.compute, None);
            device.destroy_pipeline(self.graphics, None);
            destroy_compute(device, self.compute_layout, self.set_layout, self.pool);
            device.destroy_pipeline_layout(self.graphics_layout, None);
        }
    }
}

fn layout(
    device: &ash::Device,
    sets: &[vk::DescriptorSetLayout],
) -> Result<vk::PipelineLayout, Error> {
    let info = vk::PipelineLayoutCreateInfo::default().set_layouts(sets);
    unsafe { device.create_pipeline_layout(&info, None) }.map_err(pipe_err)
}

fn graphics_pipeline(
    device: &ash::Device,
    shaders: &Shaders,
    layout: vk::PipelineLayout,
    format: vk::Format,
) -> Result<vk::Pipeline, Error> {
    let main = c"main";
    let stages = [
        stage(vk::ShaderStageFlags::VERTEX, shaders.vertex, main),
        stage(vk::ShaderStageFlags::FRAGMENT, shaders.fragment, main),
    ];
    let vertex = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let blend_attachment = vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::RGBA);
    let blend = vk::PipelineColorBlendStateCreateInfo::default()
        .attachments(std::slice::from_ref(&blend_attachment));
    let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(std::slice::from_ref(&format));
    let info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&multisample)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering);
    one_pipeline(
        unsafe {
            device.create_graphics_pipelines(
                vk::PipelineCache::null(),
                std::slice::from_ref(&info),
                None,
            )
        },
        device,
    )
}

fn compute_resources(
    device: &ash::Device,
    stamp: vk::Buffer,
) -> Result<
    (
        vk::DescriptorSetLayout,
        vk::PipelineLayout,
        vk::DescriptorPool,
        vk::DescriptorSet,
    ),
    Error,
> {
    let binding = vk::DescriptorSetLayoutBinding::default()
        .binding(0)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::COMPUTE);
    let set_info =
        vk::DescriptorSetLayoutCreateInfo::default().bindings(std::slice::from_ref(&binding));
    let set_layout =
        unsafe { device.create_descriptor_set_layout(&set_info, None) }.map_err(pipe_err)?;
    let compute_layout = match layout(device, std::slice::from_ref(&set_layout)) {
        Ok(layout) => layout,
        Err(err) => {
            unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
            return Err(err);
        }
    };
    let pool_size = vk::DescriptorPoolSize::default()
        .ty(vk::DescriptorType::STORAGE_BUFFER)
        .descriptor_count(1);
    let pool_info = vk::DescriptorPoolCreateInfo::default()
        .max_sets(1)
        .pool_sizes(std::slice::from_ref(&pool_size));
    let pool = match unsafe { device.create_descriptor_pool(&pool_info, None) } {
        Ok(pool) => pool,
        Err(result) => {
            destroy_compute(
                device,
                compute_layout,
                set_layout,
                vk::DescriptorPool::null(),
            );
            eprintln!("vk descriptor pool: {result:?}");
            return Err(Error::Pipeline);
        }
    };
    let alloc = vk::DescriptorSetAllocateInfo::default()
        .descriptor_pool(pool)
        .set_layouts(std::slice::from_ref(&set_layout));
    let set = match unsafe { device.allocate_descriptor_sets(&alloc) } {
        Ok(mut sets) => sets.pop().unwrap_or(vk::DescriptorSet::null()),
        Err(result) => {
            destroy_compute(device, compute_layout, set_layout, pool);
            eprintln!("vk descriptor set: {result:?}");
            return Err(Error::Pipeline);
        }
    };
    let buffer_info = vk::DescriptorBufferInfo::default()
        .buffer(stamp)
        .offset(0)
        .range(vk::WHOLE_SIZE);
    let write = vk::WriteDescriptorSet::default()
        .dst_set(set)
        .dst_binding(0)
        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
        .buffer_info(std::slice::from_ref(&buffer_info));
    unsafe { device.update_descriptor_sets(std::slice::from_ref(&write), &[]) };
    Ok((set_layout, compute_layout, pool, set))
}

fn compute_pipeline(
    device: &ash::Device,
    shaders: &Shaders,
    layout: vk::PipelineLayout,
) -> Result<vk::Pipeline, Error> {
    let stage = stage(vk::ShaderStageFlags::COMPUTE, shaders.compute, c"main");
    let info = vk::ComputePipelineCreateInfo::default()
        .stage(stage)
        .layout(layout);
    one_pipeline(
        unsafe {
            device.create_compute_pipelines(
                vk::PipelineCache::null(),
                std::slice::from_ref(&info),
                None,
            )
        },
        device,
    )
}

fn stage(
    stage: vk::ShaderStageFlags,
    module: vk::ShaderModule,
    name: &std::ffi::CStr,
) -> vk::PipelineShaderStageCreateInfo<'_> {
    vk::PipelineShaderStageCreateInfo::default()
        .stage(stage)
        .module(module)
        .name(name)
}

fn one_pipeline(
    result: Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
    device: &ash::Device,
) -> Result<vk::Pipeline, Error> {
    match result {
        Ok(mut pipelines) => pipelines.pop().ok_or(Error::Pipeline),
        Err((pipelines, result)) => {
            for pipeline in pipelines {
                if pipeline != vk::Pipeline::null() {
                    unsafe { device.destroy_pipeline(pipeline, None) };
                }
            }
            eprintln!("vk pipeline: {result:?}");
            Err(Error::Pipeline)
        }
    }
}

fn destroy_compute(
    device: &ash::Device,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
) {
    unsafe {
        if pool != vk::DescriptorPool::null() {
            device.destroy_descriptor_pool(pool, None);
        }
        if layout != vk::PipelineLayout::null() {
            device.destroy_pipeline_layout(layout, None);
        }
        if set_layout != vk::DescriptorSetLayout::null() {
            device.destroy_descriptor_set_layout(set_layout, None);
        }
    }
}

fn pipe_err(result: vk::Result) -> Error {
    eprintln!("vk pipeline: {result:?}");
    Error::Pipeline
}
