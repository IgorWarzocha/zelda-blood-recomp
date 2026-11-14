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

impl CpuSourceStamp {
    pub fn range(&self) -> (crate::GuestAddr, u64) {
        (crate::GuestAddr::new(self.addr), self.len)
    }
}

/// `NativeWrite` identifies a native/host page-proof mismatch, including
/// conservative revocation/topology invalidation, not an exact store address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuSourceStatus {
    Unchanged,
    OutsideCapture,
    MappingChanged,
    NativeWrite,
    CanonicalWrite,
    NativeAndCanonicalWrite,
}

/// Current interval versions, not an append-only mutation history.
#[derive(Default)]
pub(in crate::host) struct CanonicalEpochs {
    clock: u64,
    ranges: BTreeMap<u64, (u64, u64)>,
}

impl CanonicalEpochs {
    pub(super) fn write(&mut self, start: u64, end: u64) {
        self.write_many([(start, end)]);
    }

    /// All ranges belong to one AddressSpace-owned publication. No consumer
    /// can capture a source watermark between its individual masked stores.
    pub(super) fn write_many(&mut self, ranges: impl IntoIterator<Item = (u64, u64)>) {
        let mut ranges = ranges.into_iter();
        let Some(first) = ranges.next() else { return };
        self.clock = self
            .clock
            .checked_add(1)
            .expect("canonical epoch exhausted");
        for (start, end) in std::iter::once(first).chain(ranges) {
            self.write_version(start, end);
        }
    }

    fn write_version(&mut self, start: u64, end: u64) {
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
        let Some(native) = self.write_stamp_observed(addr, len, observation, true)? else {
            return Ok(None);
        };
        let (index, _, _) = self.find_span(native.addr, native.len)?;
        let mapping = &self.maps[index];
        Ok(Some(CpuSourceStamp {
            native,
            addr,
            len,
            canonical: mapping.canonical_epochs.clock,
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
        self.cpu_source_unchanged_range_observed(stamp, stamp.addr, stamp.len, observation)
    }

    pub fn cpu_source_unchanged_range_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Fail> {
        Ok(
            self.cpu_source_status_observed(stamp, addr, len, observation)?
                == CpuSourceStatus::Unchanged,
        )
    }

    pub fn cpu_source_status_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        addr: u64,
        len: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<CpuSourceStatus, Fail> {
        let Some(end) = addr
            .checked_add(len)
            .filter(|&end| len != 0 && addr >= stamp.addr && end <= stamp.addr + stamp.len)
        else {
            return Ok(CpuSourceStatus::OutsideCapture);
        };
        let lo = addr & !(PAGE_SIZE - 1);
        let hi = end
            .checked_add(PAGE_SIZE - 1)
            .ok_or(Fail { addr, size: len })?
            & !(PAGE_SIZE - 1);
        let Ok((index, first, count)) = self.find_span(lo, hi - lo) else {
            return Ok(CpuSourceStatus::MappingChanged);
        };
        let mapping = &self.maps[index];
        if !mapping.native
            || !Arc::ptr_eq(&mapping.identity, &stamp.native.identity)
            || !self.is_readable(addr, len)
        {
            return Ok(CpuSourceStatus::MappingChanged);
        }
        self.observe_cpu_range(index, lo, hi - lo, observation)?;
        let mapping = &self.maps[index];
        let native = mapping
            .source_epochs
            .unchanged_subset(&stamp.native.epochs, first, count);
        // The original capture owns a mapping-wide mutation watermark. No
        // later write can be at or below it, including same-value stores.
        // Only a changed mapping clock requires an exact interval query.
        let canonical = mapping.canonical_epochs.clock == stamp.canonical
            || mapping.canonical_epochs.version(addr, end) <= stamp.canonical;
        let status = match (native, canonical) {
            (true, true) => CpuSourceStatus::Unchanged,
            (false, true) => CpuSourceStatus::NativeWrite,
            (true, false) => CpuSourceStatus::CanonicalWrite,
            (false, false) => CpuSourceStatus::NativeAndCanonicalWrite,
        };
        Ok(status)
    }
}
