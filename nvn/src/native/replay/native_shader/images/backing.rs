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
        let mapped = available(runtime, texture, dependencies)?;
        self.0.insert(serial, mapped);
        Ok(mapped)
    }
}

pub(super) fn available(
    runtime: &Runtime,
    texture: &crate::native::texture::Texture,
    dependencies: &mut dependencies::Dependencies,
) -> Result<bool, Error> {
    let size = crate::native::texture_layout::layout(&texture.desc)
        .map_err(|error| Error::Unsupported(format!("native image layout: {error:?}")))?
        .size;
    dependencies.mapping(texture.storage, size);
    let catalog = runtime.pool_catalog()?;
    match catalog.probe_range(texture.storage, size) {
        Ok(range) => Ok(range.is_some_and(|range| range.fully_mapped())),
        Err(error) if unavailable_memory(&error) => Ok(false),
        Err(error) => Err(error),
    }
}
