//! A root allocation is per actual stage launch, including baked draws.
use super::*;

pub(super) struct RootAllocation {
    pub(super) buffer: u64,
    pub(super) address: u64,
    pub(super) fault_offset: u64,
    pub(super) size: u64,
}

impl Executor {
    pub(super) fn allocate_native_stage_root(
        &mut self,
        arena: &state_arena::Plan<'_>,
        root: &mut n::RootState,
    ) -> Result<RootAllocation, Error> {
        let buffer = self.id()?;
        let fault_offset = arena.fault_offset();
        let size = arena.size();
        let cookie = storage_fault::NativeContext::cookie(buffer);
        let mut address = 0;
        self.gpu
            .create_filled_snapshot_buffer(buffer, size, |base, write| {
                address = base;
                arena.fill(base, write, root, cookie)
            })
            .map_err(Error::Renderer)?;
        Ok(RootAllocation {
            buffer,
            address,
            fault_offset,
            size,
        })
    }
}
