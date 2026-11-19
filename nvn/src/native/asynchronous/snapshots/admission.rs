//! Exact queued-input invalidation, independent of unrelated resource writes.
use super::*;

type Revision = (u64, u64, u64, usize);

impl Runtime {
    pub(in crate::native) fn draw_tape_sources(
        &self,
        spans: &[crate::native::virtual_pool::Span],
    ) -> Result<Option<((u64, u64), Vec<u64>)>, Error> {
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(packet) = &visibility.active else {
            return Ok(None);
        };
        let cut = (packet.ticket, packet.cpu_epoch);
        let mut versions = Vec::with_capacity(spans.len());
        for span in spans {
            versions.push(match visibility.texture_sources.get_mut(&span.serial) {
                Some(versions) => versions.version(span.offset, span.size)?,
                None => 0,
            });
        }
        Ok(Some((cut, versions)))
    }

    pub(in crate::native) fn queued_input_range_revision(
        &self,
        span: crate::native::virtual_pool::Span,
    ) -> Result<Option<Revision>, Error> {
        Ok(self
            .queued_input_revision_parts(span, None, None)?
            .map(|(revision, _)| revision))
    }

    // The original pair must describe these same immutable copied intervals.
    // Equality of its whole-range observation avoids revisiting the intervals;
    // otherwise derive their maximum from this one fresh visibility snapshot.
    pub(in crate::native) fn queued_input_copy_revision(
        &self,
        span: crate::native::virtual_pool::Span,
        copies: &[std::ops::Range<u64>],
        original: Option<(Revision, u64)>,
    ) -> Result<Option<(Revision, u64)>, Error> {
        self.queued_input_revision_parts(span, Some(copies), original)
    }

    fn queued_input_revision_parts(
        &self,
        span: crate::native::virtual_pool::Span,
        copies: Option<&[std::ops::Range<u64>]>,
        original: Option<(Revision, u64)>,
    ) -> Result<Option<(Revision, u64)>, Error> {
        let (revision, versions) = {
            let mut visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            let Some(packet) = &visibility.active else {
                return Ok(None);
            };
            let identity = (packet.ticket, packet.cpu_epoch, packet.ranges.len());
            let source = visibility.texture_sources.get_mut(&span.serial);
            let (version, source) = match source {
                Some(source) => (source.version(span.offset, span.size)?, Some(source)),
                None => (0, None),
            };
            let revision = (identity.0, identity.1, version, identity.2);
            let versions =
                if copies.is_some() && !original.is_some_and(|(known, _)| known == revision) {
                    source.map(|live| live.versions().clone())
                } else {
                    None
                };
            (revision, versions)
        };
        // Every native/alias invalidation and canonical publication updates
        // this index under the active-packet lock, with a monotonic epoch.
        // Retain no tree beyond this observation. A selected maximum therefore
        // detects every later mutation of any selected interval, including ABA.
        let selected = match copies {
            None => revision.2,
            Some(_) if original.is_some_and(|(known, _)| known == revision) => {
                original.ok_or(Error::Argument)?.1
            }
            Some(copies) => {
                let mut selected = 0;
                for copy in copies {
                    if copy.start >= copy.end || copy.end > span.size {
                        return Err(Error::Argument);
                    }
                    let offset = span.offset.checked_add(copy.start).ok_or(Error::Argument)?;
                    let version = versions.as_ref().map_or(Ok(0), |versions| {
                        versions.version(offset, copy.end - copy.start)
                    })?;
                    selected = selected.max(version);
                }
                selected
            }
        };
        // Layout is diagnostic for a complete CPU input: appended history
        // cannot replace it. Mixed inputs still require exact layout, because
        // a newly captured CPU source could fill their former native holes.
        // Replacement renews cpu_epoch and the weak cut's lifetime.
        Ok(Some((revision, selected)))
    }
}
