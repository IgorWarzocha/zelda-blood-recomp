//! Reopen only revoked mappings. An insertion can fill a vacancy without
//! advancing the mapping removal revision.
use super::*;

#[derive(Default)]
pub(super) struct MappingProof {
    cut: (u64, u64),
    checked_revision: u64,
}

impl MappingProof {
    pub fn capture(device: &Device) -> Self {
        let cut = device.mapping_cut();
        Self {
            cut,
            checked_revision: cut.0,
        }
    }

    pub fn current<'a>(
        &mut self,
        device: &Device,
        uses: impl Iterator<Item = &'a PhysicalUse>,
        checks: &[nvn::NullCheck],
        holes: &[nvn::MapVacancy],
    ) -> bool {
        self.current_with(device, holes, || {
            uses.into_iter().all(|usage| usage.range.mappings_current())
                && checks.iter().all(nvn::NullCheck::mappings_current)
        })
    }

    pub fn current_with(
        &mut self,
        device: &Device,
        holes: &[nvn::MapVacancy],
        mappings_current: impl FnOnce() -> bool,
    ) -> bool {
        let cut = device.mapping_cut();
        if self.cut.0 > cut.0 || self.cut.1 > cut.1 {
            return false;
        }
        let revision = device.mapping_revision();
        if (self.checked_revision == revision || mappings_current())
            && holes.iter().all(nvn::MapVacancy::current)
        {
            self.checked_revision = revision;
            true
        } else {
            false
        }
    }
}
