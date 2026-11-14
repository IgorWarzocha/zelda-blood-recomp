//! Exact CPU releases retain bytes, not permission to reread a later arena.
use super::*;
mod catalog;
mod queued;
pub(super) use catalog::Catalog;
pub(super) use queued::Queued;

impl Runtime {
    pub(in crate::native) fn release_mapped_cpu_range(
        &self,
        object: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let pool = self.pool_info(object)?;
        if pool.cpu_base.is_none() || pool.flags & 0x309 != 0 {
            return Ok(());
        }
        let span = self
            .pool_catalog()?
            .storage_span(pool.serial, offset, size)?;
        let epoch = self.input_capture_epoch()?;
        let mut captured = Vec::new();
        let mut observation = ::memory::CpuWriteObservation::default();
        if self.pointer_capture_cpu_owned(&[span])? {
            let (snapshots, _) =
                self.capture_storage_sources(span, &mut observation, "cpu-mapped-release")?;
            if self.pointer_capture_cpu_owned(&[span])? {
                captured.extend(snapshots.into_iter().filter(|s| s.cpu_proof.is_some()));
            }
        }
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let next = visibility
            .flushed
            .replace(object, pool, span, captured, epoch)?;
        visibility.flushed = std::sync::Arc::new(next);
        Ok(())
    }

    pub(in crate::native) fn retire_mapped_cpu_releases(&self, serial: u64) -> Result<(), Error> {
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut next = (*visibility.flushed).clone();
        next.pools.remove(&serial);
        visibility.flushed = std::sync::Arc::new(next);
        Ok(())
    }
}
