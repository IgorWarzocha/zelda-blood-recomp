//! A tape carries the actual sampled owner, never a mutable image upload plan.
use super::*;
use crate::native::virtual_pool::Span;

pub(in crate::native::replay) struct SampledSource {
    serial: u64,
    allocation: u64,
    generation: u64,
    storage: u64,
    span: Span,
}

impl SampledSource {
    pub(in crate::native::replay) fn span(&self) -> &Span {
        &self.span
    }
}

impl Executor {
    pub(in crate::native::replay) fn tape_sampled_source(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<Option<SampledSource>, Error> {
        if self.operation_textures.owner(serial) != serial {
            return Ok(None);
        }
        let Some(texture) = self.textures.get(&serial) else {
            return Ok(None);
        };
        let (allocation, generation) = (texture.id, texture.generation());
        let (storage, size) = (texture.definition.storage, texture.definition.layout.size);
        let spans = runtime.gpu_spans(storage, size)?;
        let [span] = spans.as_slice() else {
            return Ok(None);
        };
        let source = SampledSource {
            serial,
            allocation,
            generation,
            storage,
            span: *span,
        };
        Ok(self
            .tape_sampled_current(runtime, &source)?
            .then_some(source))
    }

    pub(in crate::native::replay) fn tape_sampled_current(
        &mut self,
        runtime: &Runtime,
        source: &SampledSource,
    ) -> Result<bool, Error> {
        if self
            .texture_residents
            .has_overlap(std::slice::from_ref(&source.span))
            || !self.textures.get(&source.serial).is_some_and(|texture| {
                texture.id == source.allocation && texture.generation() == source.generation
            })
            || self.operation_textures.owner(source.serial) != source.serial
        {
            return Ok(false);
        }
        // The ordinary fast source test proves live canonical/GPU ownership,
        // checks the original (possibly CPU-mapped) source observation and
        // performs no transfer. An uncertain source takes real view admission.
        self.reuse_sampled_source(runtime, source.serial, source.storage, source.span.size)
    }

    pub(in crate::native::replay) fn protect_tape_sampled(&mut self, source: &SampledSource) {
        self.protect_texture_view(source.serial);
    }
}
