//! Readiness belongs to each captured publication fragment, not a page-wide
//! physical frontier. The page receipt remains the immutable commit witness.
use super::{BootFault, PagePublication, fault};

impl PagePublication {
    pub(super) fn direct_observations(&self) -> impl Iterator<Item = nvn::HostObservation> + '_ {
        self.pages.iter().flat_map(|page| {
            // An accepted release at/after the latest page writer, or a
            // qualified point in that writer's batch, accounts for the latest
            // write. Every other dirty raw fragment has its own current release.
            // Otherwise retain the original whole-page writer dependency.
            let covers_latest = page.direct.iter().any(|patch| {
                let release = patch.release.receipt();
                release.same_timeline(&page.submission.0)
                    && release.value() >= page.submission.0.value()
            });
            let page_writer = (!page.direct.is_empty() && !covers_latest)
                .then(|| page.submission.0.clone().into());
            page.direct.iter().map(|patch| patch.observation()).chain(page_writer)
        })
    }

    pub(in crate::graphics) fn pending_native_receipt(
        &self,
    ) -> Result<Option<nvn::HostObservation>, BootFault> {
        let receipts = self.readback.iter()
            .map(|readback| readback.receipt().clone().into())
            .chain(self.direct_observations());
        let mut earliest: Option<nvn::HostObservation> = None;
        for receipt in receipts {
            if !receipt.completed().map_err(fault)?
                && earliest.as_ref().is_none_or(|prior|
                    receipt.same_timeline(prior) && receipt.precedes(prior))
            {
                earliest = Some(receipt);
            }
        }
        if earliest.is_some() {
            for blocked in &self.blocked_read {
                blocked.record();
            }
        }
        Ok(earliest)
    }
}
