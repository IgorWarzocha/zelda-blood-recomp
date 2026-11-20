//! Small raw results observed by the CPU. A slot is not a source proof:
//! only an accepted producer's immutable copy at the page's current receipt is.
use super::*;

struct Slot {
    source: nvn::PhysicalSlice,
    value: Option<nvn::Readback>,
}

impl Slot {
    fn range(&self) -> Range<u64> {
        self.source.address()..self.source.address() + self.source.size()
    }
}

#[derive(Default)]
pub(super) struct Observed(std::collections::VecDeque<Slot>);

impl Observed {
    pub(super) fn forget(&mut self, range: &Range<u64>) {
        self.0.retain(|s| {
            let r = s.range();
            r.end <= range.start || r.start >= range.end
        });
    }

    pub(super) fn invalidate(&mut self, cut: &Intervals<OwnerPlane>) {
        for slot in &mut self.0 {
            if slot.value.is_some() && cut.overlaps(slot.range()).next().is_some() {
                slot.value = None;
            }
        }
    }
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn observe_raw(
        &mut self,
        source: &nvn::PhysicalSlice,
        producer: u64,
    ) -> Option<nvn::Readback> {
        if source.size() > 256 || (source.address() | source.size()) % 4 != 0 {
            return None;
        }
        let slots = &mut self.observed.0;
        if let Some(i) = slots.iter().position(|s| {
            s.source.address() == source.address() && s.source.size() == source.size()
        }) {
            let mut slot = slots.remove(i).unwrap();
            let value = slot
                .value
                .take()
                .filter(|v| v.receipt().value() == producer);
            slots.push_back(slot);
            return value;
        }
        if slots.len() == 32 {
            slots.pop_front();
        }
        slots.push_back(Slot {
            source: source.clone(),
            value: None,
        });
        None
    }

    pub(in crate::graphics::guest_memory) fn submit_observed(
        &mut self,
        device: &mut nvn::Device,
        mut batch: AliasBatch<'_>,
        seed: Option<nvn::Program>,
    ) -> Result<nvn::Submission, BootFault> {
        let mut sources = Vec::new();
        let mut indices = Vec::new();
        for (i, slot) in self.observed.0.iter().enumerate() {
            let range = slot.range();
            if batch
                .pending
                .current
                .overlaps(range.clone())
                .next()
                .is_none()
            {
                continue;
            }
            let mut raw = true;
            self.current
                .visible(&batch.pending.current, range, |_, plane| {
                    raw &= !matches!(
                        plane,
                        OwnerPlane::Image {
                            mirrored: false,
                            ..
                        }
                    );
                });
            if raw {
                sources.push(slot.source.clone());
                indices.push(i);
            }
        }
        if let Some(seed) = seed {
            batch.programs.to_mut().insert(0, seed);
        }
        let (receipt, copies) = device
            .submit_observed(&batch.programs, &sources)
            .map_err(fault)?;
        self.commit(batch);
        for (index, copy) in indices.into_iter().zip(copies) {
            self.observed.0[index].value = Some(copy);
        }
        Ok(receipt)
    }
}
