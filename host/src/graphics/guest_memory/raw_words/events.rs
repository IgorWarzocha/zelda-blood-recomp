//! Optional exact values of accepted device event producers. They authorize
//! queue ordering and completed SDK scalar reads only; guest RAM visibility
//! still belongs to canonical publication.
use super::*;
use std::sync::OnceLock;

pub(super) struct EventProof {
    address: u64,
    value: Option<u32>,
    receipt: OnceLock<nvn::Submission>,
}
impl EventProof {
    pub fn new(address: u64, value: Option<u32>) -> Self {
        Self {
            address,
            value,
            receipt: OnceLock::new(),
        }
    }
    pub fn accepted(&self, receipt: &nvn::Submission) {
        // A batch can contain unrelated work after the atomic. A missing
        // physical event point is not authority to lend its whole-tail value.
        if let Some(exact) = receipt.event_receipt(self.address) {
            self.receipt.get_or_init(|| exact.clone());
        }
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
    fn event_at(&self, address: u64) -> Option<&EventProof> {
        let end = address.checked_add(4)?;
        let (range, view) = self.0.overlaps(address..end).next()?;
        if range != (address..end) {
            return None;
        }
        let event = view.as_ref()?.event.as_deref()?;
        (event.address == address).then_some(event)
    }

    /// Nomination from the unsubmitted overlay only. A pending value is not
    /// a queue-wait receipt and grants neither visibility nor completion.
    pub fn pending_event_value(&self, address: u64) -> Option<u32> {
        let event = self.event_at(address)?;
        if event.receipt.get().is_none() { event.value } else { None }
    }

    pub fn event_producer(&self, address: u64) -> Option<(u32, nvn::Submission)> {
        let event = self.event_at(address)?;
        Some((event.value?, event.receipt.get()?.clone()))
    }

    pub fn event_observation(&self, address: u64) -> Option<(Option<u32>, nvn::Submission)> {
        let event = self.event_at(address)?;
        Some((event.value, event.receipt.get()?.clone()))
    }
}
