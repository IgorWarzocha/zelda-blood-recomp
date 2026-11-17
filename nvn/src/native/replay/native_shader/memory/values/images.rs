//! Resolve source-proven handle words through ordinary queued scalar authority.
use super::*;

impl<'a> Words<'a> {
    pub(in crate::native::replay::native_shader) fn image_inputs(
        &mut self,
        inputs: &'a super::super::super::images::HandleInputs,
    ) {
        self.image_inputs = Some(inputs);
    }

    pub(in crate::native::replay::native_shader) fn image_handle(
        &mut self,
        value: &n::ImageHandleValue,
    ) -> Result<Option<u32>, Error> {
        let Some(inputs) = self.image_inputs else {
            return Ok(None);
        };
        if !inputs.source(self.executor, self.runtime, self.source.identity())? {
            return Ok(None);
        }
        let value = match value {
            n::ImageHandleValue::Scalar(expression) => self
                .bounds(expression)?
                .filter(|(min, max)| min == max)
                .map(|(value, _)| value),
            n::ImageHandleValue::Loaded(origin) => {
                if origin.path.depth != 0
                    || origin.extent.bytes != 4
                    || origin.access != n::ACCESS_READ
                {
                    return Ok(None);
                }
                let Some(displacement) = &origin.extent.displacement else {
                    return Ok(None);
                };
                let Some(offset) = self
                    .displacement_bounds(displacement)?
                    .filter(|offset| offset.min == offset.max)
                else {
                    return Ok(None);
                };
                let Some(pointer) = self.pointer_origin(origin)? else {
                    return Ok(None);
                };
                let Some(address) = pointer
                    .checked_add_signed(offset.min)
                    .filter(|address| address.is_multiple_of(4))
                else {
                    return Ok(None);
                };
                self.scalar_bytes::<4>(Range { address, size: 4 })?
                    .map(u32::from_le_bytes)
            }
        };
        Ok(inputs
            .current(self.executor, self.runtime)?
            .then_some(value)
            .flatten())
    }
}
