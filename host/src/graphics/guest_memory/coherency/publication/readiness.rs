//! Readiness belongs to each captured publication fragment, not a page-wide
//! physical frontier. The page receipt remains the immutable commit witness.
use super::DirectPatch;
use super::{BootFault, PagePublication, fault};

impl PagePublication {
    pub(super) fn direct_observations(&self) -> impl Iterator<Item = nvn::HostObservation> + '_ {
        self.pages
            .iter()
            .flat_map(|page| direct_observations(&page.direct, &page.submission.0))
    }

    pub(in crate::graphics) fn pending_native_receipt(
        &self,
    ) -> Result<Option<nvn::HostObservation>, BootFault> {
        let receipts = self
            .readback()
            .into_iter()
            .map(|readback| readback.receipt().clone().into())
            .chain(self.direct_observations());
        let earliest = first_pending(receipts)?;
        if earliest.is_some() {
            for blocked in &self.blocked_read {
                blocked.record();
            }
        }
        Ok(earliest)
    }
}

pub(super) fn direct_observations<'a>(
    patches: &'a [DirectPatch],
    writer: &'a nvn::Submission,
) -> impl Iterator<Item = nvn::HostObservation> + 'a {
    // Every dirty fragment has its own exact release. A point in the writer's
    // submission replaces its tail only when that submission owns a fragment
    // here. Otherwise the original page-wide writer still has to complete.
    let covers_writer = patches.iter().any(|patch| {
        let release = patch.release.receipt();
        release.same_timeline(writer) && release.value() == writer.value()
    });
    let page_writer = (!patches.is_empty() && !covers_writer).then(|| writer.clone().into());
    patches
        .iter()
        .map(DirectPatch::observation)
        .chain(page_writer)
}

pub(super) fn first_pending(
    receipts: impl Iterator<Item = nvn::HostObservation>,
) -> Result<Option<nvn::HostObservation>, BootFault> {
    let mut earliest: Option<nvn::HostObservation> = None;
    let mut verified_done: Option<nvn::HostObservation> = None;
    for receipt in receipts {
        // Skip observations already dominated by an earlier pending one, or
        // plain whole-submission receipts covered by a higher completed check
        // on the same monotonic timeline within this single scan.
        if earliest
            .as_ref()
            .is_some_and(|prior| receipt.same_timeline(prior) && !receipt.precedes(prior))
        {
            continue;
        }
        if receipt.producer_position().is_none()
            && verified_done
                .as_ref()
                .is_some_and(|done| receipt.same_timeline(done) && receipt.value() <= done.value())
        {
            continue;
        }
        if !receipt.completed().map_err(fault)? {
            if earliest
                .as_ref()
                .is_none_or(|prior| receipt.same_timeline(prior) && receipt.precedes(prior))
            {
                earliest = Some(receipt);
            }
        } else if receipt.producer_position().is_none()
            && verified_done
                .as_ref()
                .is_none_or(|done| receipt.same_timeline(done) && receipt.value() > done.value())
        {
            verified_done = Some(receipt);
        }
    }
    Ok(earliest)
}
