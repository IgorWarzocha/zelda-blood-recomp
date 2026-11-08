//! Shader modules for the frame's draw and dispatch.

use ash::vk;

use crate::error::Error;

pub(super) struct Shaders {
    pub(super) vertex: vk::ShaderModule,
    pub(super) fragment: vk::ShaderModule,
    pub(super) compute: vk::ShaderModule,
}

impl Shaders {
    pub(super) fn create(device: &ash::Device) -> Result<Self, Error> {
        Ok(Self {
            vertex: module(device, include_bytes!("spirv/triangle.vert.spv"))?,
            fragment: module(device, include_bytes!("spirv/triangle.frag.spv"))?,
            compute: module(device, include_bytes!("spirv/stamp.comp.spv"))?,
        })
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_shader_module(self.compute, None);
            device.destroy_shader_module(self.fragment, None);
            device.destroy_shader_module(self.vertex, None);
        }
    }
}

fn module(device: &ash::Device, bytes: &[u8]) -> Result<vk::ShaderModule, Error> {
    let code = ash::util::read_spv(&mut std::io::Cursor::new(bytes)).map_err(|_| Error::Shader)?;
    let info = vk::ShaderModuleCreateInfo::default().code(&code);
    unsafe { device.create_shader_module(&info, None) }.map_err(|result| {
        eprintln!("vk shader: {result:?}");
        Error::Shader
    })
}
