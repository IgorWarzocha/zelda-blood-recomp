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

    pub fn current(
        &mut self,
        device: &Device,
        uses: &[PhysicalUse],
        checks: &[nvn::NullCheck],
        holes: &[nvn::MapVacancy],
    ) -> bool {
        let cut = device.mapping_cut();
        if self.cut.0 > cut.0 || self.cut.1 > cut.1 {
            return false;
        }
        let revision = device.mapping_revision();
        if (self.checked_revision == revision
            || (uses.iter().all(|usage| usage.range.mappings_current())
                && checks.iter().all(nvn::NullCheck::mappings_current)))
            && holes.iter().all(nvn::MapVacancy::current)
        {
            self.checked_revision = revision;
            true
        } else {
            false
        }
    }
}
