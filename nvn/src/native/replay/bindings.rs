//! Queue-local uniform and storage bindings.
use super::{Error, Executor, Range};
use crate::record::BindBuffer;

impl Executor {
    pub(super) fn bind(&mut self, binding: &BindBuffer, storage: bool) -> Result<(), Error> {
        let (stage, index) =
            crate::recording::buffer_slot(binding, storage).ok_or(Error::Argument)?;
        let array: &mut [Range] = if storage {
            &mut self.ssbos[stage]
        } else {
            &mut self.ubos[stage]
        };
        let target = array.get_mut(index).ok_or(Error::Argument)?;
        let next = Range {
            address: binding.address.value(),
            size: binding.size,
        };
        let changed = (target.address, target.size) != (next.address, next.size);
        *target = next;
        self.native_bank_bytes.buffers_changed(stage, changed);
        Ok(())
    }
}
