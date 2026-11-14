//! Current monotonic mutation versions for exact intervals, not global epochs
//! or an ever-growing event history. Unrelated neighbours retain their proof.
use super::Error;
use std::collections::BTreeMap;
#[derive(Clone, Default)]
pub(in crate::native) struct Versions(BTreeMap<u64, (u64, u64)>);
impl Versions {
    pub(in crate::native) fn retained_len(&self) -> usize {
        if self.0.is_empty() {
            0
        } else {
            // Account node slack and links, not just the stored triples.
            512 + self.0.len() * 4 * std::mem::size_of::<(u64, (u64, u64))>()
        }
    }
    pub(in crate::native) fn write(
        &mut self,
        start: u64,
        size: u64,
        version: u64,
    ) -> Result<(), Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        if start == end {
            return Ok(());
        }
        let mut old: Vec<_> = self.0.range(start..end).map(|(&lo, &v)| (lo, v)).collect();
        if let Some((&lo, &v)) = self
            .0
            .range(..start)
            .next_back()
            .filter(|(_, v)| v.0 > start)
        {
            old.push((lo, v));
        }
        for (lo, (hi, epoch)) in old {
            self.0.remove(&lo);
            if lo < start {
                self.0.insert(lo, (start, epoch));
            }
            if hi > end {
                self.0.insert(end, (hi, epoch));
            }
        }
        self.0.insert(start, (end, version));
        Ok(())
    }
    pub(in crate::native) fn version(&self, start: u64, size: u64) -> Result<u64, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        if start == end {
            return Ok(0);
        }
        let before = self
            .0
            .range(..start)
            .next_back()
            .filter(|(_, v)| v.0 > start)
            .map_or(0, |(_, v)| v.1);
        Ok(self
            .0
            .range(start..end)
            .map(|(_, v)| v.1)
            .fold(before, u64::max))
    }

    pub(in crate::native) fn segments(
        &self,
        start: u64,
        size: u64,
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        let mut result = Vec::new();
        let mut at = start;
        if let Some((_, &(hi, epoch))) = self
            .0
            .range(..start)
            .next_back()
            .filter(|(_, v)| v.0 > start)
        {
            let hi = hi.min(end);
            if at < hi {
                result.push((at, hi - at, epoch));
                at = hi;
            }
        }
        for (&lo, &(hi, epoch)) in self.0.range(start..end) {
            if at < lo {
                result.push((at, lo - at, 0));
            }
            let lo = at.max(lo);
            let hi = hi.min(end);
            if lo < hi {
                result.push((lo, hi - lo, epoch));
            }
            at = hi;
        }
        if at < end {
            result.push((at, end - at, 0));
        }
        Ok(result)
    }
}
