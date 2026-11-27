use super::region::SCRATCH;
use crate::kernel::Kernel;
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use native_vk::graphics::TILED_ALIAS_SPIRV;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Default)]
pub(crate) struct Cache {
    ready: OnceLock<Arc<Workspace>>,
    creating: Mutex<()>,
    kernel: OnceLock<Arc<TilingKernel>>,
}

impl Cache {
    pub(super) fn get(&self, ctx: &Arc<Context>) -> Result<Arc<Workspace>, Error> {
        if let Some(workspace) = self.ready.get() {
            return Ok(workspace.clone());
        }
        let _creating = self
            .creating
            .lock()
            .map_err(|_| Error::Invalid("tiling workspace cache poisoned"))?;
        if let Some(workspace) = self.ready.get() {
            return Ok(workspace.clone());
        }
        let workspace = Arc::new(Workspace {
            scratch: Buffer::new(ctx, SCRATCH, false)?,
            kernel: self.get_kernel(ctx)?,
        });
        let _ = self.ready.set(workspace.clone());
        Ok(workspace)
    }

    pub(crate) fn kernel(&self, ctx: &Arc<Context>) -> Result<Arc<TilingKernel>, Error> {
        if let Some(kernel) = self.kernel.get() {
            return Ok(kernel.clone());
        }
        let _creating = self
            .creating
            .lock()
            .map_err(|_| Error::Invalid("tiling kernel cache poisoned"))?;
        self.get_kernel(ctx)
    }

    fn get_kernel(&self, ctx: &Arc<Context>) -> Result<Arc<TilingKernel>, Error> {
        if let Some(kernel) = self.kernel.get() {
            return Ok(kernel.clone());
        }
        let kernel = Arc::new(TilingKernel(Kernel::new(
            ctx,
            TILED_ALIAS_SPIRV,
            96,
            "nvn.tiled_alias",
        )?));
        let _ = self.kernel.set(kernel.clone());
        Ok(kernel)
    }
}

pub(crate) struct Workspace {
    pub scratch: Arc<Buffer>,
    kernel: Arc<TilingKernel>,
}

impl std::ops::Deref for Workspace {
    type Target = TilingKernel;

    fn deref(&self) -> &Self::Target {
        &self.kernel
    }
}

pub(crate) struct TilingKernel(Kernel);

impl TilingKernel {
    pub(super) fn bind(&self, cmd: vk::CommandBuffer, addresses: &[u64; 3], strides: [u32; 2]) {
        self.bind_pipeline(cmd);
        self.addresses(cmd, addresses, strides);
    }

    pub(super) fn bind_pipeline(&self, cmd: vk::CommandBuffer) {
        let p = &self.0;
        unsafe {
            p.ctx
                .vk
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, p.handle);
        }
    }

    pub(super) fn addresses(
        &self,
        cmd: vk::CommandBuffer,
        addresses: &[u64; 3],
        strides: [u32; 2],
    ) {
        let p = &self.0;
        let bytes: [u8; 32] = std::array::from_fn(|i| {
            if i < 24 {
                addresses[i / 8].to_le_bytes()[i % 8]
            } else {
                strides[(i - 24) / 4].to_le_bytes()[i % 4]
            }
        });
        unsafe {
            p.ctx
                .vk
                .cmd_push_constants(cmd, p.layout, vk::ShaderStageFlags::COMPUTE, 64, &bytes);
        }
    }

    fn max_dispatch_words(&self) -> u32 {
        self.0.ctx.caps.limits.max_compute_work_group_count[0].saturating_mul(64)
    }

    pub(super) fn dispatch_count(&self, size: u32) -> u32 {
        size.div_ceil(4).div_ceil(self.max_dispatch_words())
    }

    pub(super) fn dispatch(&self, cmd: vk::CommandBuffer, mut words: [u32; 16], size: u32) {
        let p = &self.0;
        let max_words = self.max_dispatch_words();
        let end = size.div_ceil(4);
        let mut first = 0;
        while first < end {
            let count = (end - first).min(max_words);
            words[12] = first;
            let push: [u8; 64] = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
            unsafe {
                p.ctx
                    .vk
                    .cmd_push_constants(cmd, p.layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
                p.ctx.vk.cmd_dispatch(cmd, count.div_ceil(64), 1, 1);
            }
            first += count;
        }
    }
}
