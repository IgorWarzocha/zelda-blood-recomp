use super::{Error, Key};
use ash::vk;
use std::collections::HashMap;

pub(super) struct Pipeline {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub descriptors: vk::DescriptorSetLayout,
}
impl Pipeline {
    fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.descriptors, None);
        }
    }
}

#[derive(Default)]
pub(in crate::gpu::game::graphics) struct Pipelines {
    pub(super) entries: HashMap<Key, Pipeline>,
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect()
}
fn fragment(key: Key) -> Result<&'static [u8], Error> {
    Ok(match (key.upload, key.mode) {
        (true, 2) => include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer-1-2.frag.spv")),
        (true, 3) => include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer-1-3.frag.spv")),
        (true, 4) => include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer-1-4.frag.spv")),
        (false, 2) => include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer-0-2.frag.spv")),
        (false, 3) => include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer-0-3.frag.spv")),
        (false, 4) => include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer-0-4.frag.spv")),
        _ => return Err(Error::Unsupported),
    })
}

impl Pipelines {
    pub(in crate::gpu::game::graphics) fn destroy(&mut self, device: &ash::Device) {
        for (_, pipeline) in self.entries.drain() {
            pipeline.destroy(device);
        }
    }

    pub(super) fn prepare(
        &mut self,
        device: &ash::Device,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        key: Key,
    ) -> Result<(), Error> {
        if self.entries.contains_key(&key) {
            return Ok(());
        }
        let mut pipeline = Pipeline {
            pipeline: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
            descriptors: vk::DescriptorSetLayout::null(),
        };
        let mut modules = Vec::new();
        let result = (|| {
            pipeline.descriptors = unsafe {
                device.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&[
                        vk::DescriptorSetLayoutBinding::default()
                            .binding(0)
                            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                            .descriptor_count(1)
                            .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                    ]),
                    None,
                )
            }
            .map_err(|_| Error::Pipeline)?;
            pipeline.layout = unsafe {
                device.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&[pipeline.descriptors])
                        .push_constant_ranges(&[vk::PushConstantRange::default()
                            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
                            .offset(0)
                            .size(4)]),
                    None,
                )
            }
            .map_err(|_| Error::Pipeline)?;
            for code in [
                include_bytes!(concat!(env!("OUT_DIR"), "/ms-transfer.vert.spv")).as_slice(),
                fragment(key)?,
            ] {
                modules.push(
                    unsafe {
                        device.create_shader_module(
                            &vk::ShaderModuleCreateInfo::default().code(&words(code)),
                            None,
                        )
                    }
                    .map_err(|_| Error::Shader)?,
                );
            }
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(modules[0])
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(modules[1])
                    .name(c"main"),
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
                .line_width(1.);
            let multisample = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(key.samples)
                .sample_shading_enable(key.upload)
                .min_sample_shading(if key.upload { 1. } else { 0. });
            let stencil = vk::StencilOpState::default()
                .compare_op(vk::CompareOp::ALWAYS)
                .fail_op(vk::StencilOp::REPLACE)
                .pass_op(vk::StencilOp::REPLACE)
                .depth_fail_op(vk::StencilOp::REPLACE)
                .compare_mask(255)
                .write_mask(255);
            let depth = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(key.mode == 3)
                .depth_write_enable(key.mode == 3)
                .depth_compare_op(vk::CompareOp::ALWAYS)
                .stencil_test_enable(key.mode == 4)
                .front(stencil)
                .back(stencil);
            let colors = if key.mode < 3 {
                vec![key.format]
            } else {
                Vec::new()
            };
            let mut rendering = vk::PipelineRenderingCreateInfo::default()
                .color_attachment_formats(&colors)
                .depth_attachment_format(if key.mode == 3 {
                    key.format
                } else {
                    vk::Format::UNDEFINED
                })
                .stencil_attachment_format(if key.mode == 4 {
                    key.format
                } else {
                    vk::Format::UNDEFINED
                });
            let attachments = if key.mode < 3 {
                vec![
                    vk::PipelineColorBlendAttachmentState::default()
                        .color_write_mask(vk::ColorComponentFlags::RGBA),
                ]
            } else {
                Vec::new()
            };
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
            let dynamic = vk::PipelineDynamicStateCreateInfo::default()
                .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
            let info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex)
                .input_assembly_state(&assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&multisample)
                .depth_stencil_state(&depth)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(pipeline.layout)
                .push_next(&mut rendering);
            pipeline.pipeline = match cache.utility(device).create_graphics(device, &[info]) {
                Ok(p) => p[0],
                Err((handles, _)) => {
                    for h in handles {
                        unsafe {
                            device.destroy_pipeline(h, None);
                        }
                    }
                    return Err(Error::Pipeline);
                }
            };
            Ok(())
        })();
        for module in modules {
            unsafe {
                device.destroy_shader_module(module, None);
            }
        }
        if let Err(error) = result {
            pipeline.destroy(device);
            return Err(error);
        }
        self.entries.insert(key, pipeline);
        Ok(())
    }
}
