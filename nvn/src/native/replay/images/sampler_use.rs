//! Valid Vulkan sampler objects for native null/image-only descriptors.
use super::{Error, Executor, v};

#[derive(Default)]
pub(super) struct Usage {
    sampler: [Option<u64>; 2],
}

impl Executor {
    pub(in crate::native::replay) fn unused_sampler(
        &mut self,
        comparison: bool,
    ) -> Result<u64, Error> {
        let index = usize::from(comparison);
        if let Some(id) = self.samplers.sampler_use.sampler[index] {
            return Ok(id);
        }
        let id = self.id()?;
        // No guest parameter or pixel is substituted: the proved instruction
        // paths never read this object, or use a native null image whose result
        // cannot depend on it. Keep comparison mode consistent with shader type.
        let spec = v::SamplerCreateInfo::default()
            .max_anisotropy(1.0)
            .compare_enable(comparison)
            .compare_op(v::CompareOp::ALWAYS);
        self.gpu
            .create_sampler(id, &spec)
            .map_err(Error::Renderer)?;
        self.samplers.sampler_use.sampler[index] = Some(id);
        Ok(id)
    }
}
