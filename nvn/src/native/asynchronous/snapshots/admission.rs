//! Exact queued-input invalidation, independent of unrelated resource writes.
use super::*;

type Revision = (u64, u64, u64, usize);

impl Runtime {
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
        // Every native/alias invalidation and canonical publication updates
        // this index under the active-packet lock, with a monotonic epoch.
        // Retain no tree beyond this observation. A selected maximum therefore
        // detects every later mutation of any selected interval, including ABA.
        let version = versions
            .as_ref()
            .map_or(Ok(0), |versions| versions.version(span.offset, span.size))?;
        let revision = (ticket, cpu_epoch, version, layout);
        let selected = match copies {
            None => version,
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
