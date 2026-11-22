//! Small raw results observed by the CPU. A slot is not a source proof:
//! only an accepted producer's immutable copy at the page's current receipt is.
use super::*;

struct Slot {
    sources: Box<[nvn::PhysicalSlice]>,
    value: Option<nvn::Readback>,
}

impl Slot {
    fn ranges(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        self.sources
            .iter()
            .map(|s| s.address()..s.address() + s.size())
    }

    fn matches(&self, wanted: &[nvn::ReadResource]) -> bool {
        // Retaining each backing prevents its physical address from being reused.
        self.sources.len() == wanted.len()
            && self.sources.iter().zip(wanted).all(|(saved, wanted)| {
                raw_source(wanted)
                    .is_some_and(|s| saved.address() == s.address() && saved.size() == s.size())
            })
    }
}

fn raw_source(source: &nvn::ReadResource) -> Option<&nvn::PhysicalSlice> {
    match source {
        nvn::ReadResource::Buffer(source) => Some(source),
        nvn::ReadResource::Texture { .. } => None,
    }
}

#[derive(Default)]
pub(super) struct Observed(std::collections::VecDeque<Slot>);

impl Observed {
    pub(super) fn forget(&mut self, range: &Range<u64>) {
        self.0.retain(|s| {
            s.ranges()
                .all(|r| r.end <= range.start || r.start >= range.end)
        });
    }

    pub(super) fn invalidate(&mut self, cut: &Intervals<OwnerPlane>) {
        for slot in &mut self.0 {
            if slot.value.is_some() && slot.ranges().any(|r| cut.overlaps(r).next().is_some()) {
                slot.value = None;
            }
        }
    }

    pub(super) fn invalidate_raw(&mut self, writes: &writes::RawJournal) {
        for slot in &mut self.0 {
            if slot.value.is_some() && slot.ranges().any(|range| writes.overlaps(&range)) {
                slot.value = None;
            }
        }
    }

    pub(super) fn invalidate_image(&mut self, image: &AliasGeometry) {
        for slot in &mut self.0 {
            if slot.value.is_some()
                && slot
                    .ranges()
                    .any(|range| replicas::geometry_intersects(image, &range))
            {
                slot.value = None;
            }
        }
    }
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn observe_raw(
        &mut self,
        sources: &[nvn::ReadResource],
        producer: u64,
    ) -> Option<nvn::Readback> {
        if sources.is_empty() {
            return None;
        }
        sources.iter().try_fold(256u64, |remaining, source| {
            let s = raw_source(source)?;
            if !(s.address() | s.size()).is_multiple_of(4) {
                return None;
            }
            remaining.checked_sub(s.size())
        })?;
        let slots = &mut self.observed.0;
        if let Some(i) = slots.iter().position(|slot| slot.matches(sources)) {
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
            sources: sources.iter().filter_map(raw_source).cloned().collect(),
            value: None,
        });
        None
    }

    pub(in crate::graphics::guest_memory) fn submit_observed(
        &mut self,
        device: &mut nvn::Device,
        batch: AliasBatch<'_>,
        seed: Option<nvn::Program>,
        host_writes: &[nvn::PhysicalSlice],
    ) -> Result<nvn::Submission, BootFault> {
        let mut sources = Vec::new();
        let mut indices = Vec::new();
        for (i, slot) in self.observed.0.iter().enumerate() {
            if !host_writes.is_empty()
                && slot.ranges().all(|range| {
                    host_writes.iter().any(|write| {
                        write.address() <= range.start
                            && write.address() + write.size() >= range.end
                    })
                })
            {
                continue;
            }
            if !slot.ranges().any(|range| batch.pending.wrote(&range)) {
                continue;
            }
            if slot.ranges().all(|r| {
                let mut raw = true;
                self.current.visible(&batch.pending.current, r, |_, plane| {
                    raw &= !matches!(plane, OwnerPlane::Image(_));
                });
                raw
            }) {
                sources.push(slot.sources.as_ref());
                indices.push(i);
            }
        }
        let (receipt, copies) = batch
            .programs
            .submit_observed(device, seed, &sources, host_writes)
            .map_err(fault)?;
        self.commit(batch);
        let mut raw = Vec::new();
        for span in host_writes {
            let range = span.address()..span.address() + span.size();
            raw.extend(
                self.current
                    .overlaps(range)
                    .filter_map(|(part, owner)| matches!(owner, OwnerPlane::Raw).then_some(part)),
            );
        }
        writes::coalesce(&mut raw);
        self.host_visible
            .set_disjoint(&raw, HostVisible(receipt.clone()));
        for (index, copy) in indices.into_iter().zip(copies) {
            self.observed.0[index].value = Some(copy);
        }
        Ok(receipt)
    }
}
