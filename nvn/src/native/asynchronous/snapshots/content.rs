//! Native output lineage is independent of its later CPU visibility release.
use super::*;
use crate::native::DeviceSession;

impl DeviceSession {
    // Immutable version metadata only. A consumer retaining this observation
    // must keep its original source authority and validate later mutations.
    pub(in crate::native) fn native_content_snapshot(
        &self,
        serial: u64,
    ) -> Result<Option<crate::native::range_versions::Versions>, Error> {
        Ok(self
            .shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .native_content
            .get(&serial)
            .map(|live| live.versions().clone()))
    }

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
        let versions = self.native_content_snapshot(serial)?;
        ranges
            .iter()
            .map(|&(offset, size)| {
                versions
                    .as_ref()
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
        self.shared
            .sync
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .native_content
            .get_mut(&serial)
            .map_or(Ok(0), |live| live.version(offset, size))
    }

    pub(in crate::native) fn native_content_segments(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let versions = self.native_content_snapshot(serial)?;
        let mut result = Vec::new();
        for &(offset, size) in ranges {
            if let Some(versions) = &versions {
                result.extend(versions.segments(offset, size)?);
            } else if size != 0 {
                offset.checked_add(size).ok_or(Error::Argument)?;
                result.push((offset, size, 0));
            }
        }
        Ok(result)
    }
}
