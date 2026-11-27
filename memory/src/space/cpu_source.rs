//! Exact canonical-byte and native-page validity for retained GPU sources.
use super::AddressSpace;
use crate::{
    CpuSourceBytes, CpuSourceLease, CpuSourceStamp, CpuSourceStatus, CpuWriteObservation, Error,
    GuestAddr,
};
use std::ops::Range;

impl AddressSpace {
    /// The new checked capture cut, never authority across migration.
    pub fn promote_cpu_source(
        &mut self,
        range: Range<u64>,
    ) -> Option<(CpuSourceBytes<'_>, CpuSourceStamp)> {
        self.ready().ok()?;
        self.host.promote_cpu_source(range)
    }

    /// Revoke the lease now. Retry asynchronous migration only while a live
    /// CPU/GPU observer, pin or history obligation still prevents it.
    pub fn retire_cpu_source(&mut self, range: &Range<u64>, lease: &CpuSourceLease) -> Option<u64> {
        self.ready().ok()?;
        self.host.retire_cpu_source(range, lease)
    }

    /// Only the original, still-resident GPU seed can supply this witness.
    /// Failure keeps the caller's ordinary checked source observation.
    pub fn reuse_cpu_source_first_write(
        &self,
        range: &Range<u64>,
        stamp: &CpuSourceStamp,
    ) -> Option<CpuSourceBytes<'_>> {
        self.ready().ok()?;
        self.host.reuse_cpu_source_first_write(range, stamp)
    }

    /// Admit one current CPU-owned hole. The borrowed owner can classify and
    /// copy multiple witness fragments after a single address-space harvest.
    pub fn cpu_source_observe(
        &mut self,
        range: Range<u64>,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<CpuSourceBytes<'_>>, Error> {
        self.ready()?;
        if range.start >= range.end {
            return Ok(None);
        }
        self.host
            .cpu_source_observe(range, observation)
            .map_err(|failure| Error::Host {
                what: "GPU source cut",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Capture only at the original checked producer handoff. This is not CPU
    /// ownership; the consumer must independently validate GPU-content lineage.
    pub fn cpu_source_stamp(
        &mut self,
        addr: GuestAddr,
        size: u64,
    ) -> Result<Option<CpuSourceStamp>, Error> {
        self.ready()?;
        self.host
            .cpu_source_stamp(addr.get(), size)
            .map_err(|failure| Error::Host {
                what: "GPU source stamp capture",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// The observation period obeys the same native freshness boundary as
    /// ordinary CPU stamps; start a new period at every admission/handoff.
    pub fn cpu_source_stamp_observed(
        &mut self,
        addr: GuestAddr,
        size: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<Option<CpuSourceStamp>, Error> {
        self.ready()?;
        self.host
            .cpu_source_stamp_observed(addr.get(), size, observation)
            .map_err(|failure| Error::Host {
                what: "GPU source stamp observation",
                addr: failure.addr,
                size: failure.size,
            })
    }

    pub fn cpu_source_unchanged(&mut self, stamp: &CpuSourceStamp) -> Result<bool, Error> {
        self.ready()?;
        self.host
            .cpu_source_unchanged(stamp)
            .map_err(|failure| Error::Host {
                what: "GPU source stamp comparison",
                addr: failure.addr,
                size: failure.size,
            })
    }

    pub fn cpu_source_unchanged_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Error> {
        self.ready()?;
        self.host
            .cpu_source_unchanged_observed(stamp, observation)
            .map_err(|failure| Error::Host {
                what: "GPU source stamp observed comparison",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Narrow the ORIGINAL capture proof to a selected fragment. A clipped
    /// source retains no authority outside its original exact logical range.
    pub fn cpu_source_unchanged_range_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        addr: GuestAddr,
        size: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<bool, Error> {
        self.ready()?;
        self.host
            .cpu_source_unchanged_range_observed(stamp, addr.get(), size, observation)
            .map_err(|failure| Error::Host {
                what: "GPU source subset comparison",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Same comparison with a typed rejection component; this does not renew
    /// proofs, read bytes or weaken native same-value/ABA invalidation.
    pub fn cpu_source_status_observed(
        &mut self,
        stamp: &CpuSourceStamp,
        addr: GuestAddr,
        size: u64,
        observation: &mut CpuWriteObservation,
    ) -> Result<CpuSourceStatus, Error> {
        self.ready()?;
        self.host
            .cpu_source_status_observed(stamp, addr.get(), size, observation)
            .map_err(|failure| Error::Host {
                what: "GPU source subset status",
                addr: failure.addr,
                size: failure.size,
            })
    }
}
