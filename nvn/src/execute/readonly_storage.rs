//! A narrow binding change to one original direct draw. All other operands,
//! shader effects, sample/query ownership and draw arguments are unchanged.
use super::*;
use crate::{Device, PhysicalUse, Program, ReadonlyStorageStage};

impl Launch {
    pub(crate) fn readonly_storage_candidate(
        &self,
    ) -> Option<(&Arc<dyn ReadonlyStorageStage>, &PhysicalSlice)> {
        let draw = self.draw()?;
        if !self.packet.qualifiers.is_empty() || draw.diagnostics.is_some() {
            return None;
        }
        let candidates = self.packet.readonly_storage.as_ref()?;
        let inputs = || {
            self.packet.uses.iter().chain(
                self.packet
                    .materials
                    .iter()
                    .flat_map(|material| material.buffers()),
            )
        };
        candidates
            .iter()
            .flat_map(|stage| stage.candidates().iter().map(move |slice| (stage, slice)))
            .filter(|(_, slice)| {
                slice.mappings_current()
                    && inputs()
                        .filter(|input| input.range.span.overlaps(&slice.span))
                        .exactly_one_read(slice)
                    && !draw.inputs().any(|input| input.span.overlaps(&slice.span))
            })
            .max_by_key(|(_, slice)| slice.size())
    }

    pub(crate) fn use_readonly_storage(
        &self,
        device: &Device,
        stage: &Arc<dyn ReadonlyStorageStage>,
        original: &PhysicalSlice,
        captured: PhysicalSlice,
    ) -> Result<Program, Error> {
        let draw = self
            .draw()
            .ok_or(Error::Invalid("storage replacement is not a draw"))?;
        let mut packet = self.packet.clone();
        let slot = stage.slot();
        if packet.roots.get(slot) != Some(&stage.original_root())
            || original.size() != captured.size()
            || !captured.is_private_data()
            || captured.writable
        {
            return Err(Error::Invalid(
                "storage replacement has a different root or extent",
            ));
        }
        let (root, owners) = stage.replace(&device.preparation, original, &captured)?;
        packet.roots[slot] = root;
        let mut uses: Vec<_> = packet
            .uses
            .iter()
            .filter(|input| !input.range.same_range(original))
            .cloned()
            .collect();
        uses.extend(
            owners
                .into_iter()
                .chain([captured])
                .map(|range| PhysicalUse {
                    range,
                    write: false,
                    read_role: crate::PhysicalReadRole::Private,
                }),
        );
        packet.uses = uses.into();
        packet.readonly_storage = None;
        let plan = self.plan.as_ref().and_then(plan::WeakPlan::upgrade);
        let mut recording = device.begin_recording();
        device.record(&mut recording, |r| {
            // The alternate binding removes the physical read, not the
            // original mapping's liveness requirement at queue acceptance.
            r.admit_physical(original, false, false, false, crate::InputRole::Other)?;
            r.launch(
                &self.pipeline,
                &packet,
                Action::Draw(draw.clone()),
                self.samples.as_ref(),
                plan.as_ref(),
            )
        })?;
        device.preparation().sealing().finish_linkable(recording)
    }
}

trait ExactRead<'a>: Iterator<Item = &'a PhysicalUse> {
    fn exactly_one_read(mut self, expected: &PhysicalSlice) -> bool
    where
        Self: Sized,
    {
        self.next()
            .is_some_and(|input| !input.write && input.range.same_range(expected))
            && self.next().is_none()
    }
}
impl<'a, I: Iterator<Item = &'a PhysicalUse>> ExactRead<'a> for I {}
