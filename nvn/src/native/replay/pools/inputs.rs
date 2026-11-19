//! Writable GPU producers consume their own queued CPU input generation too.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay) fn finish_queued_input_operation(&mut self) -> bool {
        if self
            .queued_input_scope
            .as_ref()
            .is_some_and(InputScope::crossed_prefix)
        {
            // The consumer is now recorded, but its prologue must still preserve
            // copies in earlier prefixes. Seal this tail before another command.
            true
        } else {
            self.queued_input_scope = None;
            false
        }
    }

    pub(in crate::native::replay) fn range_with_queued_inputs(
        &mut self,
        runtime: &DeviceSession,
        range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        let binding = self.range(runtime, range)?;
        self.seed_queued_pool_inputs(runtime, range, binding, transients)
    }

    pub(in crate::native::replay) fn seed_queued_pool_inputs(
        &mut self,
        runtime: &DeviceSession,
        mut range: Range,
        binding: (u64, u64, u64),
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        range.size = binding.2;
        let inputs = self.queued_pool_inputs(runtime, range)?;
        self.seed_pool_inputs(runtime, binding, inputs, transients)
    }

    pub(in crate::native::replay) fn seed_pool_inputs(
        &mut self,
        runtime: &DeviceSession,
        binding: (u64, u64, u64),
        inputs: Vec<crate::native::asynchronous::CapturedInputPart>,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        // The same pool buffer remains the writable owner. Never privately
        // split a readonly alias from this operation's actual shader stores.
        let shadow = self
            .memory
            .pools
            .by_id(binding.0)
            .ok_or(Error::Object(binding.0))?
            .shadow
            .clone();
        let admitted: Vec<_> = inputs
            .iter()
            .map(|part| {
                Ok(binding
                    .1
                    .checked_add(part.output.start)
                    .ok_or(Error::Argument)?
                    ..binding
                        .1
                        .checked_add(part.output.end)
                        .ok_or(Error::Argument)?)
            })
            .collect::<Result<_, Error>>()?;
        let scope = self.queued_input_scope.get_or_insert_with(Default::default);
        let inputs = shadow.unseeded_inputs(binding.1, inputs, scope)?;
        let mut pieces = Vec::new();
        let mut seeds = Vec::with_capacity(inputs.len());
        for part in inputs {
            let offset = binding
                .1
                .checked_add(part.output.start)
                .ok_or(Error::Argument)?;
            for (relative, source, source_offset, bytes) in
                self.queued_source_chunks(&part, transients)?
            {
                pieces.push((
                    source,
                    source_offset,
                    offset.checked_add(relative).ok_or(Error::Argument)?,
                    bytes,
                ));
            }
            seeds.push((offset, part));
        }
        let mut restart = false;
        if !pieces.is_empty() {
            self.gpu
                .copy_buffer_pack(binding.0, &pieces, true)
                .map_err(Error::Renderer)?;
            // Attach baselines only after the complete real body copy records.
            // No widened source chunk may overwrite an authoritative GPU hole.
            let before = shadow.input_copy_snapshot()?;
            let scope = self.queued_input_scope.get_or_insert_with(Default::default);
            shadow.seed_inputs(&seeds, scope)?;
            let after = shadow.input_copy_snapshot()?;
            let mut copies = Vec::with_capacity(seeds.len());
            for (offset, part) in &seeds {
                let mut span = shadow.span;
                span.offset = *offset;
                span.size = part.output.end - part.output.start;
                span.cpu_address = span.cpu_address.map(|base| base + offset);
                let size = usize::try_from(span.size).map_err(|_| Error::Argument)?;
                let end = part.offset.checked_add(size).ok_or(Error::Argument)?;
                let bytes = part.bytes.get(part.offset..end).ok_or(Error::Argument)?;
                copies.push((span, bytes));
            }
            restart = self.native_pointer_reads.invalidate_inputs(
                self.command_cursor,
                &copies,
                &before,
                &after,
            )?;
        }
        if let Some(cut) = runtime.queued_native_input_cut()? {
            // These are complete admitted source intervals, not just scalar
            // words discovered by a later shader. Reused exact copy seeds have
            // already passed the same original-input identity checks above.
            shadow.remember_packet_sources(runtime, &cut, &admitted)?;
        }
        if restart {
            // Seal real copies and restart the WHOLE prepared operation.
            return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
        }
        Ok(binding)
    }
}
