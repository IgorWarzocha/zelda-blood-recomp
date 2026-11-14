//! GPU source validity separates exact canonical stores from native page writes.
use super::*;
use std::collections::BTreeMap;

/// Not CPU ownership: pair with the consumer's original GPU-content lineage.
/// Canonical stores invalidate exactly their bytes; native/host stores and ABA
/// invalidate their whole page. Capture only at a checked producer handoff.
#[derive(Clone)]
pub struct CpuSourceStamp {
    native: CpuWriteStamp,
    addr: u64,
    len: u64,
    canonical: u64,
}

/// Current interval versions, not an append-only mutation history.
#[derive(Default)]
pub(in crate::host) struct CanonicalEpochs {
    clock: u64,
    ranges: BTreeMap<u64, (u64, u64)>,
}

impl CanonicalEpochs {
    pub(super) fn write(&mut self, start: u64, end: u64) {
        self.clock = self
            .clock
            .checked_add(1)
            .expect("canonical epoch exhausted");
        let mut old: Vec<_> = self
            .ranges
            .range(start..end)
            .map(|(&a, &b)| (a, b))
            .collect();
        if let Some((&lo, &v)) = self
            .ranges
            .range(..start)
            .next_back()
            .filter(|(_, v)| v.0 > start)
        {
            old.push((lo, v));
        }
        for (lo, (hi, version)) in old {
            self.ranges.remove(&lo);
            if lo < start {
                self.ranges.insert(lo, (start, version));
            }
            if hi > end {
                self.ranges.insert(end, (hi, version));
            }
        }
        self.ranges.insert(start, (end, self.clock));
    }

    fn version(&self, start: u64, end: u64) -> u64 {
        let before = self
            .ranges
            .range(..start)
            .next_back()
            .filter(|(_, v)| v.0 > start)
            .map_or(0, |(_, v)| v.1);
        self.ranges
            .range(start..end)
            .map(|(_, v)| v.1)
            .fold(before, u64::max)
    }
}

impl HostMap {
    pub fn cpu_source_stamp(
        &mut self,
        addr: u64,
        len: u64,
    ) -> Result<Option<CpuSourceStamp>, Fail> {
        self.cpu_source_stamp_observed(addr, len, &mut CpuWriteObservation::default())
    }

    pub fn cpu_source_stamp_observed(
        &mut self,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<CpuSourceStamp>, Fail> {
        let Some(mut native) = self.cpu_write_stamp_observed(addr, len, observation)? else {
            return Ok(None);
        };
        let (index, first, count) = self.find_span(native.addr, native.len)?;
        let mapping = &self.maps[index];
        native.epochs = mapping.source_epochs.stamp(first, count);
        Ok(Some(CpuSourceStamp {
            native,
            addr,
            len,
            canonical: mapping.canonical_epochs.version(addr, addr + len),
        }))
    }

    pub fn cpu_source_unchanged(&mut self, stamp: &CpuSourceStamp) -> Result<bool, Fail> {
        self.cpu_source_unchanged_observed(stamp, &mut CpuWriteObservation::default())
    }

    pub fn cpu_source_unchanged_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Fail> {
        let Some(index) = self.observe_stamp(&stamp.native, observation)? else {
            return Ok(false);
        };
        let mapping = &self.maps[index];
        Ok(mapping.source_epochs.unchanged(&stamp.native.epochs)
            && mapping
                .canonical_epochs
                .version(stamp.addr, stamp.addr + stamp.len)
                == stamp.canonical)
    }
}
