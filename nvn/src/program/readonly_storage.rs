use super::*;
use crate::{Device, PhysicalSlice, ReadonlyStorageStage, execute::Launch};

impl Program {
    fn sole_storage_draw(&self) -> Option<&Launch> {
        if self.0.gate.is_some()
            || !self.0.tail.is_empty()
            || !self.0._bridges.is_empty()
            || !self.0._launches.is_empty()
            || self.0.source.window_extent.is_some()
        {
            return None;
        }
        match self.0.source.ops.as_slice() {
            [Op::Launch(launch)] => Some(launch),
            _ => None,
        }
    }

    pub fn readonly_storage_candidate(
        &self,
    ) -> Option<(&Arc<dyn ReadonlyStorageStage>, &PhysicalSlice)> {
        self.sole_storage_draw()?.readonly_storage_candidate()
    }

    pub fn bind_captured_readonly_storage(
        &self,
        device: &Device,
        stage: &Arc<dyn ReadonlyStorageStage>,
        original: &PhysicalSlice,
        captured: PhysicalSlice,
    ) -> Result<Program, Error> {
        self.0.validate(&device.maps)?;
        self.sole_storage_draw()
            .ok_or(Error::Invalid("expected one original graphics launch"))?
            .use_readonly_storage(device, stage, original, captured)
    }
}
