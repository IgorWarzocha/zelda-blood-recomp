//! Queue-local uniform and storage bindings.
use super::{Error, Executor, Range};
use crate::record::BindBuffer;

impl Executor {
    pub(super) fn bind(&mut self, binding: &BindBuffer, storage: bool) -> Result<(), Error> {
        let stage = usize::try_from(binding.stage)
            .ok()
            .filter(|&n| n < 8)
            .ok_or(Error::Argument)?;
        let index = usize::try_from(binding.index).map_err(|_| Error::Argument)?;
        let array: &mut [Range] = if storage {
            &mut self.ssbos[stage]
        } else {
            &mut self.ubos[stage]
        };
        *array.get_mut(index).ok_or(Error::Argument)? = Range {
            address: binding.address.value(),
            size: binding.size,
        };
        Ok(())
    }
}
