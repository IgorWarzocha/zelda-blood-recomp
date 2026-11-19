//! Publish raw completed texels before updating retained comparison witnesses.
use super::*;
use crate::native::DeviceSession;
use std::sync::Arc;

impl ImageWriteback {
    pub(super) fn apply_tiled(
        &self,
        runtime: &DeviceSession,
        completed: &vk::Completed,
        ticket: &vk::BufferReadbackTicket,
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-canonical",
            "raw-ticket-and-generation",
        );
        timing.resource(self.serial, self.retained_bytes / 2);
        // with_ranges retains staging and checks this ticket's actual physical
        // completion. Padding in its zeroed scratch is never canonical data.
        ticket
            .with_ranges(completed, |ranges| -> Result<(), Error> {
                let [bytes] = ranges else {
                    return Err(Error::Argument);
                };
                let mut state = self.shadow.lock().map_err(|_| Error::Argument)?;
                self.progress.validate(self.generation)?;
                if bytes.len() != state.bytes.len() {
                    return Err(Error::Argument);
                }
                let mut end = 0;
                for range in self.written_ranges.iter() {
                    if range.start < end || range.start > range.end || range.end > bytes.len() {
                        return Err(Error::Argument);
                    }
                    end = range.end;
                }
                self.validate_publication_backing(runtime, bytes.len())?;
                timing.advance("canonical-publication");
                let proof = if let Some(inherited) = &state.inherited {
                    runtime.gpu_write_inherited_ranges(
                        self.storage,
                        &inherited.bytes,
                        &state.bytes,
                        bytes,
                        &self.written_ranges,
                        inherited.proof.as_deref(),
                    )?
                } else {
                    runtime.gpu_write_ranges_if_unchanged(
                        self.storage,
                        &state.bytes,
                        bytes,
                        &self.written_ranges,
                    )?;
                    None
                };
                timing.advance("retained-witness-update");
                // E and G are original immutable witnesses throughout publication.
                // Only afterwards may a uniquely owned payload change in place;
                // outstanding consumers force ordinary Arc copy-on-write.
                let inherited = match state.inherited.take() {
                    None => None,
                    Some(inherited) if inherited.bytes.same(&state.bytes) => {
                        // Release this duplicate handle before updating G, then
                        // reconstruct the shared E/G identity from that result.
                        drop(inherited.bytes);
                        Some(None)
                    }
                    Some(mut inherited) => {
                        let canonical = inherited.bytes.make_mut();
                        for range in self.written_ranges.iter() {
                            crate::native::virtual_pool::merge_gpu_bytes(
                                &mut canonical[range.clone()],
                                &state.bytes[range.clone()],
                                &bytes[range.clone()],
                            )?;
                        }
                        Some(Some(inherited.bytes))
                    }
                };
                let gpu = state.bytes.make_mut();
                for range in self.written_ranges.iter() {
                    gpu[range.clone()].copy_from_slice(&bytes[range.clone()]);
                }
                state.inherited = inherited.map(|canonical| InheritedCanonical {
                    bytes: canonical.unwrap_or_else(|| state.bytes.clone()),
                    proof: proof.map(Arc::new),
                });
                state.image_generation = self.image_generation;
                state.equal_capture = Default::default();
                self.finish_publication(runtime, ticket.byte_len(), bytes.len())
            })
            .map_err(Error::Renderer)??;
        Ok(())
    }

    pub(super) fn validate_publication_backing(
        &self,
        runtime: &DeviceSession,
        size: usize,
    ) -> Result<(), Error> {
        let current = runtime.gpu_spans(self.storage, size as u64)?;
        if current.len() != self.backing.len()
            || current
                .iter()
                .zip(self.backing.iter())
                .any(|(current, original)| {
                    current.serial != original.serial
                        || current.offset != original.offset
                        || current.size != original.size
                        || current.cpu_address != original.cpu_address
                })
        {
            return Err(Error::Unsupported(
                "image canonical publication backing changed after recording".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn finish_publication(
        &self,
        runtime: &DeviceSession,
        ticket_bytes: u64,
        size: usize,
    ) -> Result<(), Error> {
        self.progress.finish(self.generation)?;
        super::super::traffic::readback(ticket_bytes);
        super::super::traffic::materialized(runtime, self.storage, size as u64);
        Ok(())
    }
}
