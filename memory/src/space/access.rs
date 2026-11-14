use crate::host::HostMap;
use crate::{Error, GuestAddr};

impl super::AddressSpace {
    /// Copy `out.len()` bytes from `addr` (`plat_mem_read`).
    ///
    /// Refuses pages outside this address space before using `process_vm_readv`.
    /// A failed host copy can leave a prefix in `out`, but never faults.
    pub fn read(&self, addr: GuestAddr, out: &mut [u8]) -> Result<(), Error> {
        if !self.readable(addr, out.len() as u64) {
            return Err(Error::Unreadable {
                addr: addr.get(),
                size: out.len() as u64,
            });
        }
        HostMap::read_cpu(self.host.cpu_guard().as_ref(), addr.get(), out)
    }

    /// Actual owned, committed pages. This is not QueryMemory classification.
    pub fn readable(&self, addr: GuestAddr, size: u64) -> bool {
        self.host.is_readable(addr.get(), size)
    }

    /// Actual owned, writable pages, including committed stacks and TLS.
    pub fn writable(&self, addr: GuestAddr, size: u64) -> bool {
        self.host.is_writable(addr.get(), size)
    }

    /// Store `data` at `addr`.
    ///
    /// The bytes are written at the host pointer, as `ST8` and the `memcpy` in
    /// `stack_move` do. A page this space has not committed read-write returns
    /// [`Error::NotWritable`] instead of faulting. Thaw a frozen region first.
    pub fn write(&mut self, addr: GuestAddr, data: &[u8]) -> Result<(), Error> {
        self.host
            .write(addr.get(), data)
            .map_err(|_| Error::NotWritable {
                addr: addr.get(),
                size: data.len() as u64,
            })
    }

    /// Store only sorted disjoint ranges of `data`, preserving all holes.
    /// All destinations are validated before any store; touched watch pages
    /// advance once for this publication rather than once per tiny byte run.
    pub fn write_ranges(
        &mut self,
        addr: GuestAddr,
        data: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Error> {
        self.host
            .write_ranges(addr.get(), data, ranges)
            .map_err(|_| Error::Host {
                what: "invalid or unwritable masked store ranges",
                addr: addr.get(),
                size: data.len() as u64,
            })
    }

    /// Overlap-safe guest copy, thawing and tracking the destination stores.
    /// GPU visibility must be established before taking the address-space lock.
    pub fn move_bytes(&mut self, dst: GuestAddr, src: GuestAddr, size: u64) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        if !self.readable(src, size) {
            return Err(Error::Unreadable {
                addr: src.get(),
                size,
            });
        }
        self.thaw(dst, size)?;
        self.host
            .move_bytes(dst.get(), src.get(), size)
            .map_err(|_| Error::NotWritable {
                addr: dst.get(),
                size,
            })
    }

    /// Pages written since the last reset (`mem_written_pages`).
    ///
    /// Fills `pages` with 4 KiB addresses, at most `pages.len()`. A page past
    /// that stays reported. The range must lie in the stack/heap block or the
    /// alias region; otherwise the result is `u64::MAX`.
    ///
    /// Includes native generated stores via Linux async userfaultfd write
    /// watch. Untracked reservations return `u64::MAX` (upload eagerly).
    pub fn written_pages(
        &mut self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        self.collect_written(addr.get(), size, pages, true)
    }

    /// Same as [`Self::written_pages`] without resetting the watch (`mem_written_peek`).
    pub fn written_peek(
        &mut self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        self.collect_written(addr.get(), size, pages, false)
    }

    fn collect_written(
        &mut self,
        addr: u64,
        size: u64,
        pages: &mut [GuestAddr],
        reset: bool,
    ) -> Result<u64, Error> {
        self.ready()?;
        if pages.is_empty() || size == 0 {
            return Ok(0);
        }
        if !self.watched(addr, size) {
            return Ok(u64::MAX);
        }
        let found = self
            .host
            .written(addr, size, pages.len(), reset)
            .map_err(|_| Error::Host {
                what: "native write watch scan",
                addr,
                size,
            })?;
        let Some(found) = found else {
            return Ok(u64::MAX);
        };
        for (slot, page) in pages.iter_mut().zip(&found) {
            *slot = GuestAddr::new(*page);
        }
        Ok(found.len() as u64)
    }

    /// Observe CPU stores at page granularity, including same-value and ABA
    /// native stores. `None` means no reliable backend, never assumed clean.
    /// This does not synchronize subsequent stores or permit tiled GPU data
    /// to overwrite an unbridged partial CPU mutation.
    pub fn cpu_write_stamp(
        &mut self,
        addr: GuestAddr,
        size: u64,
    ) -> Result<Option<crate::CpuWriteStamp>, Error> {
        self.ready()?;
        self.host
            .cpu_write_stamp(addr.get(), size)
            .map_err(|_| Error::Host {
                what: "CPU write stamp scan",
                addr: addr.get(),
                size,
            })
    }

    pub fn cpu_write_unchanged(&mut self, stamp: &crate::CpuWriteStamp) -> Result<bool, Error> {
        self.ready()?;
        self.host
            .cpu_write_unchanged(stamp)
            .map_err(|failure| Error::Host {
                what: "CPU write stamp comparison",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Retain queue-time write history for exactly these native mapping ranges,
    /// without copying their bytes or authorizing future GPU/CPU ownership.
    pub fn cpu_write_checkpoint(
        &mut self,
        ranges: &[(GuestAddr, u64)],
    ) -> Result<crate::CpuWriteCheckpoint, Error> {
        self.ready()?;
        let ranges: Vec<_> = ranges
            .iter()
            .map(|(addr, size)| (addr.get(), *size))
            .collect();
        self.host
            .cpu_write_checkpoint(&ranges)
            .map_err(|failure| Error::Host {
                what: "CPU write checkpoint harvest",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Freshly observe an exact checkpoint-covered range. Mapping changes,
    /// page-level ABA stores and bytes outside the original scope reject it.
    pub fn cpu_write_unchanged_since(
        &mut self,
        checkpoint: &crate::CpuWriteCheckpoint,
        addr: GuestAddr,
        size: u64,
    ) -> Result<bool, Error> {
        self.ready()?;
        self.host
            .cpu_write_unchanged_since(checkpoint, addr.get(), size)
            .map_err(|failure| Error::Host {
                what: "CPU write checkpoint comparison",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Freeze scoped per-page observations for comparison with prior immutable
    /// CPU stamps. This retains metadata, not guest bytes, and does not assert
    /// simultaneous multi-page state or freshness at final queue enqueue.
    pub fn cpu_write_observation_snapshot(
        &mut self,
        ranges: &[(GuestAddr, u64)],
    ) -> Result<crate::CpuWriteSnapshot, Error> {
        self.ready()?;
        let ranges: Vec<_> = ranges
            .iter()
            .map(|(addr, size)| (addr.get(), *size))
            .collect();
        self.host
            .cpu_write_observation_snapshot(&ranges)
            .map_err(|failure| Error::Host {
                what: "CPU write observation snapshot harvest",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Begin a bounded, caller-owned CPU source observation period. Native
    /// stores are harvested on first touch of each requested page, not here.
    /// Discard at CPU publication, acquire, mutation or ownership boundaries.
    pub fn cpu_write_observation(&self) -> crate::CpuWriteObservation {
        crate::CpuWriteObservation::default()
    }

    /// Capture using this period's first-touch native observations plus current
    /// tracked host-write epochs. This is not a fresh native scan on reuse.
    pub fn cpu_write_stamp_observed(
        &mut self,
        addr: GuestAddr,
        size: u64,
        observation: &mut crate::CpuWriteObservation,
    ) -> Result<Option<crate::CpuWriteStamp>, Error> {
        self.ready()?;
        self.host
            .cpu_write_stamp_observed(addr.get(), size, observation)
            .map_err(|_| Error::Host {
                what: "CPU source observation scan",
                addr: addr.get(),
                size,
            })
    }

    /// Compare against the bounded period, not unpublished later native stores.
    /// Explicit host writes and mapping transitions remain observable.
    pub fn cpu_write_unchanged_observed(
        &mut self,
        stamp: &crate::CpuWriteStamp,
        observation: &mut crate::CpuWriteObservation,
    ) -> Result<bool, Error> {
        self.ready()?;
        self.host
            .cpu_write_unchanged_observed(stamp, observation)
            .map_err(|failure| Error::Host {
                what: "CPU source observation comparison",
                addr: failure.addr,
                size: failure.size,
            })
    }
}
