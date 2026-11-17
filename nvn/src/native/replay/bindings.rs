//! Queue-local uniform and storage bindings.
use super::{Error, Executor, Range};
use crate::record::BindBuffer;

impl Executor {
    pub(super) fn bind(&mut self, binding: &BindBuffer, storage: bool) -> Result<(), Error> {
        let binding = crate::recording::buffer_binding(binding, storage).ok_or(Error::Argument)?;
        let array: &mut [Range] = if storage {
            &mut self.ssbos[binding.stage]
        } else {
            &mut self.ubos[binding.stage]
        };
        let target = array.get_mut(binding.slot).ok_or(Error::Argument)?;
        let next = Range {
            address: binding.range.address.value(),
            size: binding.range.size,
        };
        let changed = (target.address, target.size) != (next.address, next.size);
        *target = next;
        self.native_bank_bytes
            .buffers_changed(binding.stage, changed);
        Ok(())
    }
}
