//! A narrow binding change to one original direct draw. All other operands,
//! shader effects, sample/query ownership and draw arguments are unchanged.
use super::*;
use crate::{Device, PhysicalUse, ReadonlyStorageStage};

impl Launch {
    pub(crate) fn readonly_storage_candidates(
        &self,
    ) -> impl Iterator<Item = (&Arc<dyn ReadonlyStorageStage>, &PhysicalSlice)> + '_ {
        let draw = self
            .draw()
            .filter(|draw| self.packet.qualifiers.is_empty() && draw.diagnostics.is_none());
        let inputs = move || {
            self.packet.uses.iter().chain(
                self.packet
                    .materials
                    .iter()
                    .flat_map(|material| material.buffers()),
            )
        };
        self.packet
            .readonly_storage
            .as_deref()
            .filter(|_| draw.is_some())
            .into_iter()
            .flatten()
            .flat_map(|stage| stage.candidates().iter().map(move |slice| (stage, slice)))
            .filter(move |(_, slice)| {
                inputs()
                    .filter(|input| input.range.span.overlaps(&slice.span))
                    .exactly_one_read(slice)
                    && draw.is_some_and(|draw| {
                        !draw.inputs().any(|input| input.span.overlaps(&slice.span))
                    })
            })
    }

    pub(crate) fn use_readonly_storage(
        &self,
        device: &Device,
        stage: &Arc<dyn ReadonlyStorageStage>,
        original: &PhysicalSlice,
        captured: PhysicalSlice,
    ) -> Result<Arc<Launch>, Error> {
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
            r.launch(
                &self.pipeline,
                &packet,
                Action::Draw(draw.clone()),
                self.samples.as_ref(),
                plan.as_ref(),
            )
        })?;
        // The ordered source keeps every original mapping and completion
        // obligation; only this physical launch is overlaid at its old index.
        match recording.ops.pop() {
            Some(Op::Launch(launch)) if recording.ops.is_empty() => Ok(launch),
            _ => Err(Error::Invalid(
                "readonly storage produced a different launch shape",
            )),
        }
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
