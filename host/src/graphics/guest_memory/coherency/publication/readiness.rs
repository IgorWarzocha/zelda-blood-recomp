//! Physical readiness is owned by the publication captured at the original cut.
use super::{BootFault, PagePublication, fault};

impl PagePublication {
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
                        .map(|patch| &patch.release)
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
