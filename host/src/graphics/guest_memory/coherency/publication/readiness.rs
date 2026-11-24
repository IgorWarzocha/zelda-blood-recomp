//! Physical readiness is owned by the publication captured at the original cut.
use super::{BootFault, PagePublication, fault};

impl PagePublication {
    pub(in crate::graphics) fn pending_native_receipt(
        &self,
    ) -> Result<Option<nvn::HostObservation>, BootFault> {
        let pending = if let Some(point) = &self.point {
            (!point.completed().map_err(fault)?).then(|| point.clone())
        } else {
            self.pending_receipt()?.map(Into::into)
        };
        if pending.is_some()
            && let Some(blocked) = &self.blocked_read
        {
            blocked.record();
        }
        Ok(pending)
    }

    /// A submitted receipt that still prevents this exact publication. Once all
    /// receipts complete, finish only reads and decodes bytes and verifies verdicts;
    /// the native timeline remembers completion monotonically.
    pub(in crate::graphics) fn pending_receipt(
        &self,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        let receipts =
            self.readback
                .iter()
                .map(nvn::Readback::receipt)
                .chain(self.pages.iter().flat_map(|page| {
                    page.direct
                        .iter()
                        .map(|patch| patch.release.receipt())
                        .chain((!page.direct.is_empty()).then_some(&page.submission.0))
                }));
        let mut observed = None;
        for receipt in receipts {
            if observed == Some(receipt.value()) {
                continue;
            }
            if !receipt.completed().map_err(fault)? {
                return Ok(Some(receipt.clone()));
            }
            observed = Some(receipt.value());
        }
        Ok(None)
    }
}
