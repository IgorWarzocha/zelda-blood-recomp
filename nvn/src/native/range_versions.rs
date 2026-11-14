//! Exact interval versions with immutable snapshots and subtree maxima.
//! Whole covered subtrees answer a version query without visiting their leaves.
mod tree;
use super::Error;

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
            self.0 = tree::replace(self.0.clone(), start, end, version);
        }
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

    pub(in crate::native) fn segments(
        &self,
        start: u64,
        size: u64,
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        let mut result = Vec::new();
        let mut at = start;
        if start != end {
            tree::segments(&self.0, start, end, &mut at, &mut result);
        }
        if at < end {
            result.push((at, end - at, 0));
        }
        Ok(result)
    }
}
