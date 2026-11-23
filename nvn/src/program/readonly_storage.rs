use super::*;
use crate::{Device, PhysicalSlice, ReadonlyStorageStage};

pub struct Candidate {
    at: usize,
    stage: Arc<dyn ReadonlyStorageStage>,
    bounds: PhysicalSlice,
}

impl Candidate {
    pub fn operation(&self) -> usize {
        self.at
    }

    pub fn range(&self) -> &PhysicalSlice {
        &self.bounds
    }
}

pub(super) struct Replacement {
    pub(super) at: usize,
    pub(super) op: Op,
}

impl Program {
    fn storage_source(&self) -> Option<&Source> {
        if self.0.gate.is_some()
            || !self.0.tail.is_empty()
            || !self.0._bridges.is_empty()
            || !self.0._launches.is_empty()
            || self.0.storage_override.is_some()
            || self.0.source.window_extent.is_some()
            || self.0.source.metadata().has_scene
            || self.0.source.ops.len() > fusion::MAX_OPS
        {
            return None;
        }
        Some(&self.0.source)
    }

    pub fn readonly_storage_candidate(&self) -> Option<&Candidate> {
        let source = self.storage_source()?;
        source
            .readonly_storage
            .get_or_init(|| Candidate::select(source))
            .as_ref()
            .filter(|row| row.bounds.mappings_current())
    }

    pub fn bind_captured_readonly_storage(
        &self,
        device: &Device,
        candidate: &Candidate,
        captured: PhysicalSlice,
    ) -> Result<Program, Error> {
        self.0.validate(&device.maps)?;
        if !self
            .readonly_storage_candidate()
            .is_some_and(|row| std::ptr::eq(row, candidate))
        {
            return Err(Error::Invalid(
                "expected original graphics storage nomination",
            ));
        }
        let Op::Launch(launch) = &self.0.source.ops[candidate.at] else {
            return Err(Error::Invalid("storage nomination lost its launch"));
        };
        let alternate =
            launch.use_readonly_storage(device, &candidate.stage, &candidate.bounds, captured)?;
        let mut variant = Compiled::unencoded(
            self.0.source.clone(),
            self.0.ctx.clone(),
            device.maps.revision(),
            Product::Linking(Box::default()),
        );
        Arc::get_mut(&mut variant.0).unwrap().storage_override = Some(Arc::new(Replacement {
            at: candidate.at,
            op: Op::Launch(alternate),
        }));
        Ok(variant)
    }
}

impl Candidate {
    fn select(source: &Source) -> Option<Self> {
        source
            .ops
            .iter()
            .enumerate()
            .filter_map(|(at, op)| match op {
                Op::Launch(launch) => Some((at, launch)),
                _ => None,
            })
            .flat_map(|(at, launch)| {
                launch
                    .readonly_storage_candidates()
                    .map(move |(stage, bounds)| (at, stage, bounds))
            })
            .filter(|(at, _, range)| {
                let span = range.address()..range.address() + range.size();
                // Other points retain original physical/alias effects. Decline
                // even a read overlap; it would still need the resident bytes.
                source
                    .metadata()
                    .points
                    .iter()
                    .filter(|point| point.index != *at)
                    .flat_map(|point| point.physical.guest_physical())
                    .all(|row| row.address + row.size <= span.start || row.address >= span.end)
            })
            .max_by_key(|(_, _, bounds)| bounds.size())
            .map(|(at, stage, bounds)| Self {
                at,
                stage: stage.clone(),
                bounds: bounds.clone(),
            })
    }
}
