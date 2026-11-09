//! Working copy of the newest save. The last unmount drops changes no commit took.

use crate::CallError;
use crate::disk;

use super::copy::{CopyStats, copy_tree};
use super::{SaveTransaction, journal};

impl SaveTransaction {
    pub fn create_working_copy(&mut self) -> Result<(), CallError> {
        let source = self.newest().to_path_buf();
        let work = self.layout.working_copy.clone();
        disk::remove_tree(&work).map_err(journal)?;
        let mut stats = CopyStats::default();
        if let Err(err) = copy_tree(&source, &work, None, false, &mut stats) {
            let _ = disk::remove_tree(&work);
            return Err(journal(err));
        }
        Ok(())
    }

    /// Clear the dirty bit and remove the working copy.
    ///
    /// Removal is best-effort. A file can still be open; the next working copy
    /// removes the directory again.
    pub fn discard_working_copy(&mut self) -> Result<(), CallError> {
        self.activity.dirty = false;
        let _ = disk::remove_tree(&self.layout.working_copy);
        Ok(())
    }
}
