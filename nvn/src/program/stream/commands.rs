//! One semantic programme may issue several ordered primary commands. Fresh
//! admission/output segments and retained draw bodies share one receipt.
use crate::{Error, context::Context, program::storage};
use ash::vk;

pub(in crate::program) struct Commands {
    pub slots: Vec<storage::Slot>,
    pub handles: Vec<vk::CommandBuffer>,
    pub generated: Vec<vk::CommandBuffer>,
}

pub(in crate::program) struct Chain<'a> {
    ctx: &'a Context,
    borrowed: Option<vk::CommandBuffer>,
    external: bool,
    flags: vk::CommandBufferUsageFlags,
    slots: Vec<storage::Slot>,
    handles: Vec<vk::CommandBuffer>,
    generated: Vec<vk::CommandBuffer>,
}

impl<'a> Chain<'a> {
    pub fn new(
        ctx: &'a Context,
        borrowed: Option<vk::CommandBuffer>,
        flags: vk::CommandBufferUsageFlags,
    ) -> Self {
        Self {
            ctx,
            external: borrowed.is_some(),
            borrowed,
            flags,
            slots: Vec::new(),
            handles: Vec::new(),
            generated: Vec::new(),
        }
    }

    pub fn segment<T>(
        &mut self,
        record: impl FnOnce(vk::CommandBuffer) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let encode = |cmd| {
            unsafe {
                self.ctx.vk.begin_command_buffer(
                    cmd,
                    &vk::CommandBufferBeginInfo::default().flags(self.flags),
                )?;
            }
            let result = record(cmd)?;
            unsafe { self.ctx.vk.end_command_buffer(cmd) }?;
            Ok(result)
        };
        if let Some(cmd) = self.borrowed.take() {
            let result = encode(cmd)?;
            self.handles.push(cmd);
            return Ok(result);
        }
        if self.external {
            return Err(Error::Invalid(
                "diagnostic command cannot own a generated chain",
            ));
        }
        let slot = self.ctx.program_storage()?;
        let cmd = slot.command();
        // Keep one pool lock for this complete fresh segment. Never hold it
        // while leasing or recording another segment from the same pool.
        let result = slot.record(encode);
        self.slots.push(slot);
        let result = result?;
        self.handles.push(cmd);
        Ok(result)
    }

    pub fn command_count(&self) -> usize {
        self.handles.len()
    }

    pub fn retained(&mut self, product: &super::super::tapes::Product) {
        for cmd in product.preprocess.into_iter().chain([product.command]) {
            self.handles.push(cmd);
            self.generated.push(cmd);
        }
    }

    /// Secondary draw-island CBs execute inside an existing primary CB via
    /// `vkCmdExecuteCommands`; track exclusivity without pushing to `handles`.
    pub fn track_secondary(&mut self, cmd: vk::CommandBuffer) {
        self.generated.push(cmd);
    }

    pub fn finish(mut self) -> Commands {
        Commands {
            slots: std::mem::take(&mut self.slots),
            handles: std::mem::take(&mut self.handles),
            generated: std::mem::take(&mut self.generated),
        }
    }
}

impl Drop for Chain<'_> {
    fn drop(&mut self) {
        for slot in self.slots.drain(..) {
            self.ctx.retire_program_storage(slot);
        }
    }
}
