//! Physical readiness is owned by the publication captured at the original cut.
use super::{BootFault, PagePublication, PendingPage, fault};

impl PendingPage {
    pub(super) fn direct_receipts(&self) -> impl Iterator<Item = &nvn::Submission> {
        self.direct
            .iter()
            .map(|patch| &patch.release)
            .chain((!self.direct.is_empty()).then_some(&self.submission.0))
    }
}

impl PagePublication {
    /// A submitted receipt that still prevents this exact publication. Once all
    /// receipts complete, finish only reads and decodes bytes and verifies verdicts;
    /// the native timeline remembers completion monotonically.
    pub(in crate::graphics) fn pending_receipt(
        &self,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        let receipts = self
            .readback
            .iter()
            .map(nvn::Readback::receipt)
            .chain(self.pages.iter().flat_map(PendingPage::direct_receipts));
        first_pending(receipts)
    }
}

pub(super) fn first_pending<'a>(
    receipts: impl Iterator<Item = &'a nvn::Submission>,
) -> Result<Option<nvn::Submission>, BootFault> {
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

pub(super) fn verify_ready<'a>(
    receipts: impl Iterator<Item = &'a nvn::Submission>,
    ns: u64,
) -> Result<(), BootFault> {
    let mut waited = None;
    for receipt in receipts {
        if waited == Some(receipt.value()) {
            continue;
        }
        if !receipt.wait_timeout(ns).map_err(fault)? {
            return Err(fault("NVN raw publication producer did not complete"));
        }
        waited = Some(receipt.value());
    }
    Ok(())
}
