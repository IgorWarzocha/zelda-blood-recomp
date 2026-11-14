//! Native output lineage is independent of its later CPU visibility release.
use super::*;

impl Runtime {
    // Only Shadow's checked publication of an ALREADY recorded buffer writer
    // uses this boundary. Image/host stores must still invalidate native bytes.
    pub(in crate::native) fn note_buffer_publication_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        self.note_write_ranges(serial, ranges, false)
    }

    pub(in crate::native) fn native_content_versions(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<u64>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        ranges
            .iter()
            .map(|&(offset, size)| {
                visibility
                    .native_content
                    .get(&serial)
                    .map_or(Ok(0), |versions| versions.version(offset, size))
            })
            .collect()
    }

    pub(in crate::native) fn native_content_version(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        self.native_content_versions(serial, &[(offset, size)])?
            .first()
            .copied()
            .ok_or(Error::Argument)
    }

    pub(in crate::native) fn native_content_segments(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let mut result = Vec::new();
        for &(offset, size) in ranges {
            if let Some(versions) = visibility.native_content.get(&serial) {
                result.extend(versions.segments(offset, size)?);
            } else if size != 0 {
                offset.checked_add(size).ok_or(Error::Argument)?;
                result.push((offset, size, 0));
            }
        }
        Ok(result)
    }
}
