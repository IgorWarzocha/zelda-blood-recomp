//! Exact interval versions with immutable snapshots and subtree maxima.
//! Whole covered subtrees answer a version query without visiting their leaves.
mod live;
mod receipt;
mod tree;
use super::Error;
pub(in crate::native) use live::LiveVersions;
pub(in crate::native) use receipt::Receipt;

#[derive(Clone, Default)]
pub(in crate::native) struct Versions(tree::Link);

impl Versions {
    pub(in crate::native) fn retained_len(&self) -> usize {
        self.0.as_ref().map_or(0, |root| {
            // Per-owner accounting is conservative when snapshots share nodes.
            // Include Arc headers and allocation slack, without walking them.
            512 + root.nodes * (std::mem::size_of::<tree::Node>() + 32)
        })
    }

    pub(in crate::native) fn same_snapshot(&self, other: &Self) -> bool {
        tree::same(&self.0, &other.0)
    }

    pub(in crate::native) fn write(
        &mut self,
        start: u64,
        size: u64,
        version: u64,
    ) -> Result<(), Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        if start != end {
            self.0 = tree::replace(self.0.take(), start, end, version);
        }
        Ok(())
    }

    /// One exact mutation batch, sorted by start with disjoint nonempty ranges.
    /// Tuples hold (start, end, original version); gaps retain their old values.
    pub(in crate::native) fn write_sorted(
        &mut self,
        updates: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        let mut previous_end = 0;
        for &(start, end, _) in updates {
            if start >= end || start < previous_end {
                return Err(Error::Argument);
            }
            previous_end = end;
        }
        self.0 = tree::replace_sorted(self.0.take(), updates);
        Ok(())
    }

    pub(in crate::native) fn version(&self, start: u64, size: u64) -> Result<u64, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        Ok(if start == end {
            0
        } else {
            tree::maximum(&self.0, start, end)
        })
    }

    /// Visit exact latest-written intervals newer than one backing-wide cut.
    /// Replacement preserves any parts of older writes not overwritten again.
    pub(in crate::native) fn visit_newer(&self, since: u64, mut visit: impl FnMut(u64, u64)) {
        tree::visit_newer(&self.0, since, &mut visit);
    }

    /// A single stored interval or an untouched gap proves every selected byte.
    /// A maximum alone never establishes this certificate.
    pub(in crate::native) fn uniform(&self, start: u64, size: u64) -> Result<Option<u64>, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        Ok(if start == end {
            Some(0)
        } else {
            tree::uniform(&self.0, start, end)
        })
    }

    /// Retain only original intervals intersecting the selection. Unselected
    /// branches cannot force copy-on-write on this snapshot's behalf.
    pub(in crate::native) fn selected(&self, start: u64, size: u64) -> Result<Self, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        Ok(Self(tree::selected(&self.0, start, end)))
    }

    pub(in crate::native) fn bounded_segments(
        &self,
        start: u64,
        size: u64,
        limit: usize,
    ) -> Result<Option<Vec<(u64, u64, u64)>>, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        let mut result = Vec::new();
        let mut at = start;
        if start != end && !tree::segments::<true>(&self.0, start, end, &mut at, &mut result, limit)
        {
            return Ok(None);
        }
        if at < end {
            if result.len() == limit {
                return Ok(None);
            }
            result.push((at, end - at, 0));
        }
        Ok(Some(result))
    }

    pub(in crate::native) fn segments(
        &self,
        start: u64,
        size: u64,
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        let mut result = Vec::new();
        let mut at = start;
        if start != end {
            tree::segments::<false>(&self.0, start, end, &mut at, &mut result, usize::MAX);
        }
        if at < end {
            result.push((at, end - at, 0));
        }
        Ok(result)
    }
}
