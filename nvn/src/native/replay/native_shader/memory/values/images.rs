//! Resolve source-proven handle words through ordinary queued scalar authority.
use super::*;
use crate::native::replay::image_receipt::Reason;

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
    ) -> Result<Result<u32, Reason>, Error> {
        self.image_rejection = None;
        let Some(inputs) = self.image_inputs else {
            return Ok(Err(Reason::NoProof));
        };
        if !inputs.source(self.executor, self.runtime, self.source.identity())? {
            return Ok(Err(Reason::StaleProof));
        }
        let (value, missing) = match value {
            n::ImageHandleValue::Scalar(expression) => self
                .bounds(expression)?
                .map_or((None, Reason::ScalarUnavailable), |(min, max)| {
                    ((min == max).then_some(min), Reason::NonSingleton)
                }),
            n::ImageHandleValue::Loaded(origin) => {
                if origin.path.depth != 0
                    || origin.extent.bytes != 4
                    || origin.access != n::ACCESS_READ
                {
                    return Ok(Err(Reason::UnsupportedLoad));
                }
                let Some(displacement) = &origin.extent.displacement else {
                    return Ok(Err(Reason::UnsupportedLoad));
                };
                let Some(offset) = self
                    .displacement_bounds(displacement)?
                    .filter(|offset| offset.min == offset.max)
                else {
                    return Ok(Err(self.image_rejection.unwrap_or(Reason::Displacement)));
                };
                let Some(pointer) = self.pointer_origin(origin)? else {
                    return Ok(Err(self.image_rejection.unwrap_or(Reason::PointerUnavailable)));
                };
                let Some(address) = pointer
                    .checked_add_signed(offset.min)
                    .filter(|address| address.is_multiple_of(4))
                else {
                    return Ok(Err(Reason::InvalidAddress));
                };
                (
                    self.scalar_bytes::<4>(Range { address, size: 4 })?
                        .map(u32::from_le_bytes),
                    Reason::WordUnavailable,
                )
            }
        };
        if !inputs.current(self.executor, self.runtime)? {
            return Ok(Err(Reason::StaleProof));
        }
        Ok(value.ok_or_else(|| self.image_rejection.unwrap_or(missing)))
    }
}
