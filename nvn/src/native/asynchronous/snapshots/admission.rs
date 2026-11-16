//! Exact queued-input invalidation, independent of unrelated resource writes.
use super::*;

impl Runtime {
    pub(in crate::native) fn queued_input_range_revision(
        &self,
        span: crate::native::virtual_pool::Span,
    ) -> Result<Option<(u64, u64, u64, usize)>, Error> {
        let (ticket, cpu_epoch, layout, versions) = {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            let Some(packet) = &visibility.active else {
                return Ok(None);
            };
            (
                packet.ticket,
                packet.cpu_epoch,
                packet.ranges.len(),
                visibility.texture_sources.get(&span.serial).cloned(),
            )
        };
        // This index receives every native/alias invalidation and canonical
        // publication under the same lock that mutates the active packet.
        // It proves only that a previously complete CPU input is unchanged.
        let version = versions
            .as_ref()
            .map_or(Ok(0), |versions| versions.version(span.offset, span.size))?;
        Ok(Some((ticket, cpu_epoch, version, layout)))
    }
}
