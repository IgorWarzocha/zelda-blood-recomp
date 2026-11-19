//! Complete CPU sources retain the exact range owner's unchanged observation.
use super::*;
use crate::native::DeviceSession;
use std::sync::atomic::{AtomicBool, Ordering};

pub(in crate::native::asynchronous::snapshots) struct ActiveInputs(Arc<AtomicBool>);

impl Default for ActiveInputs {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

impl Drop for ActiveInputs {
    fn drop(&mut self) {
        // A suspended packet may keep its capture alive. Its receipts expire
        // at withdrawal, before another packet or a CPU acquire can use replay.
        self.0.store(false, Ordering::Release);
    }
}

pub(in crate::native) struct SourceReceipt {
    active: Arc<AtomicBool>,
    range: crate::native::range_versions::Receipt,
    revision: Revision,
}

impl SourceReceipt {
    pub(in crate::native) fn observed(&self) -> Revision {
        self.revision
    }

    // Complete CPU sources are unaffected by appended layout. Mixed sources
    // must still observe the current layout and their native complement.
    pub(in crate::native) fn current(
        &self,
        runtime: &DeviceSession,
    ) -> Result<Option<Revision>, Error> {
        // Avoid the loan, not its failure verdict. A poisoned visibility owner
        // cannot validate a source even if no range mutation reached its memo.
        if runtime.shared.sync.visibility.is_poisoned() {
            return Err(Error::Argument);
        }
        Ok((self.active.load(Ordering::Acquire) && self.range.current()).then_some(self.revision))
    }
}

impl DeviceSession {
    pub(in crate::native) fn queued_input_source_receipt(
        &self,
        span: crate::native::virtual_pool::Span,
    ) -> Result<Option<SourceReceipt>, Error> {
        let mut visibility = self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(packet) = &visibility.active else {
            return Ok(None);
        };
        let identity = (packet.ticket, packet.cpu_epoch, packet.ranges.len());
        let active = visibility
            .input_receipts
            .get_or_insert_with(Default::default)
            .0
            .clone();
        // Even an untouched zero-version range needs its live owner: the first
        // later write must invalidate this observation before updating bytes.
        let (version, range) = visibility
            .texture_sources
            .entry(span.serial)
            .or_default()
            .receipt(span.offset, span.size)?;
        Ok(Some(SourceReceipt {
            active,
            range,
            revision: (identity.0, identity.1, version, identity.2),
        }))
    }
}
