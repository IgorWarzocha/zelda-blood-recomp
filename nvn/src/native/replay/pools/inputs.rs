//! Writable GPU producers consume their own queued CPU input generation too.
use super::*;

impl Executor {
    pub(in crate::native::replay) fn range_with_queued_inputs(
        &mut self,
        runtime: &Runtime,
        mut range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        let binding = self.range(runtime, range)?;
        range.size = binding.2;
        let inputs = self.queued_pool_cpu_inputs(runtime, range)?;
        // The same pool buffer remains the writable owner. Never privately
        // split a readonly alias from this operation's actual shader stores.
        let shadow = self
            .pools
            .values()
            .find(|p| p.id == binding.0)
            .ok_or(Error::Object(binding.0))?
            .shadow
            .clone();
        for part in inputs {
            let offset = binding
                .1
                .checked_add(part.output.start)
                .ok_or(Error::Argument)?;
            // An earlier identical copy in this body survives its common CPU
            // prologue. A new preparation or GPU writer invalidates that proof.
            if shadow.input_seeded_in_body(offset, &part)? {
                continue;
            }
            for (relative, source, source_offset, bytes) in
                self.queued_source_chunks(&part, transients)?
            {
                self.gpu
                    .copy_buffer(
                        source,
                        source_offset,
                        binding.0,
                        offset.checked_add(relative).ok_or(Error::Argument)?,
                        bytes,
                    )
                    .map_err(Error::Renderer)?;
            }
            // Attach the baseline only AFTER the real copy records: source
            // preparation may submit an older prefix before this copy exists.
            // Vulkan's CPU publication prologue precedes these body copies,
            // so later live arena bytes cannot overwrite this queued input.
            shadow.seed_input(offset, part)?;
        }
        Ok(binding)
    }
}
