use crate::{Error, context::Context};
use ash::vk;
use native_vk::graphics::{DeviceShaderStage, create_device_compute};
use std::sync::Arc;
pub(crate) struct Kernel {
    pub(crate) ctx: Arc<Context>,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) handle: vk::Pipeline,
}

impl Kernel {
    pub(crate) fn new(ctx: &Arc<Context>, spirv: &[u8], size: u32) -> Result<Self, Error> {
        let mut p = Kernel {
            ctx: ctx.clone(),
            layout: vk::PipelineLayout::null(),
            handle: vk::Pipeline::null(),
        };
        let d = &ctx.vk;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(size)];
        unsafe {
            p.layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push),
                None,
            )?;
        }
        let words = ash::util::read_spv(&mut std::io::Cursor::new(spirv))
            .map_err(|_| Error::Invalid("invalid native utility shader"))?;
        p.handle = unsafe {
            create_device_compute(
                d,
                p.layout,
                &DeviceShaderStage {
                    stage: vk::ShaderStageFlags::COMPUTE,
                    spirv: &words,
                    specialization: &[],
                    subgroup32: false,
                    full_subgroups: false,
                },
            )
        }?;
        Ok(p)
    }
}
impl Drop for Kernel {
    fn drop(&mut self) {
        let d = &self.ctx.vk;
        unsafe {
            d.destroy_pipeline(self.handle, None);
            d.destroy_pipeline_layout(self.layout, None);
        }
    }
}
