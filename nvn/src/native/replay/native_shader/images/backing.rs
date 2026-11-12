//! Registration leases retain definitions, not mappings of their storage.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Mapped(HashMap<u64, bool>);

impl Mapped {
    pub(super) fn available(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        texture: &crate::native::texture::Texture,
        dependencies: &mut dependencies::Dependencies,
    ) -> Result<bool, Error> {
        if let Some(&mapped) = self.0.get(&serial) {
            return Ok(mapped);
        }
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|error| Error::Unsupported(format!("native image layout: {error:?}")))?
            .size;
        dependencies.mapping(texture.storage, size);
        let mapped = match runtime.gpu_spans(texture.storage, size) {
            Ok(_) => true,
            Err(error) if unavailable_memory(&error) => false,
            Err(error) => return Err(error),
        };
        self.0.insert(serial, mapped);
        Ok(mapped)
    }
}
