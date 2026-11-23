//! Optional exact values of accepted device event producers. They authorize
//! queue ordering only; CPU visibility still belongs to canonical publication.
use super::*;
use std::sync::OnceLock;

pub(super) struct EventProof {
    address: u64,
    value: u32,
    receipt: OnceLock<nvn::Submission>,
}
impl EventProof {
    pub fn new(address: u64, value: u32) -> Self {
        Self {
            address,
            value,
            receipt: OnceLock::new(),
        }
    }
    pub fn accepted(&self, receipt: &nvn::Submission) {
        self.receipt.get_or_init(|| receipt.clone());
    }
}
impl Words {
    pub fn changes_event(&self, address: u64) -> bool {
        self.0.overlaps(address..address + 4).next().is_some()
    }

    pub fn event_result(
        &self,
        pending: &Self,
        loan: &mut WordLoan<'_>,
        producer: &RawProducer,
    ) -> Option<u32> {
        let RawProducer::Event { dst, add, value } = producer else {
            return None;
        };
        if *add {
            self.read_checked(pending, loan, dst.start)
                .ok()
                .map(|(prior, _)| prior.wrapping_add(*value))
        } else {
            Some(*value)
        }
    }
    pub fn event_producer(&self, address: u64) -> Option<(u32, nvn::Submission)> {
        let end = address.checked_add(4)?;
        let (range, view) = self.0.overlaps(address..end).next()?;
        if range != (address..end) {
            return None;
        }
        let event = view.as_ref()?.event.as_ref()?;
        (event.address == address)
            .then(|| (event.value, event.receipt.get().cloned()))
            .and_then(|(value, receipt)| receipt.map(|receipt| (value, receipt)))
    }
}
