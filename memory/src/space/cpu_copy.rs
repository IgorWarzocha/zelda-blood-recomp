//! Bulk guest access retains mappings, never the address-space mutex.
use super::AddressSpace;
use crate::{Error, GuestAddr};
use std::sync::{Arc, Mutex};

impl AddressSpace {
    pub const SHARED_CPU_COPY_LIMIT: usize = 256 * 1024;

    /// The caller excludes GPU ownership of these exact sixteen bytes and
    /// retains that exclusion through the store. Never release a native guard.
    pub fn try_shared_cpu_zero_pair(&mut self, dst: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        if dst.get() & 15 != 0 || !self.writable(dst, 16) || self.frozen(dst)? {
            return Ok(false);
        }
        self.host
            .try_shared_cpu_zero_pair(dst.get())
            .map_err(|failure| Error::Host {
                what: "CPU store generation preservation",
                addr: failure.addr,
                size: failure.size,
            })
    }

    /// Copy already-admitted canonical source bytes to an overwrite-only
    /// destination. The caller owns GPU exclusion for both exact operands.
    /// Destination-page publications must be excluded. Disjoint retained buffer
    /// owners require original-proof validation before this store and renewal
    /// afterward under their owner locks and this same AddressSpace loan.
    /// An unsupported mapping keeps the original guest-pointer copy path.
    /// No guest PTE is admitted or released here.
    pub fn try_shared_cpu_copy(
        &mut self,
        dst: GuestAddr,
        src: GuestAddr,
        size: usize,
    ) -> Result<bool, Error> {
        self.ready()?;
        // Bound the locked copy and leave non-shared, uncommitted and frozen
        // operands to the ordinary pin/thaw/execute path.
        let len = size as u64;
        if size == 0
            || size > Self::SHARED_CPU_COPY_LIMIT
            || !self.readable(src, len)
            || !self.writable(dst, len)
        {
            return Ok(false);
        }
        self.thaw(dst, len)?;
        self.host
            .try_shared_cpu_copy(dst.get(), src.get(), size)
            .map_err(|failure| Error::Host {
                what: "CPU copy generation preservation",
                addr: failure.addr,
                size: failure.size,
            })
    }
}

/// An overlap-safe CPU copy over the original guest mappings. `execute`
/// validates and pins both ranges under the same lock as write admission.
/// The caller retains GPU CPU-visibility admission through `execute`.
pub struct CpuMemoryCopy {
    space: Arc<Mutex<AddressSpace>>,
    dst: GuestAddr,
    src: GuestAddr,
    size: usize,
    pins: Option<[u64; 2]>,
    started: bool,
}

impl CpuMemoryCopy {
    pub fn new(
        space: Arc<Mutex<AddressSpace>>,
        dst: GuestAddr,
        src: GuestAddr,
        size: u64,
    ) -> Result<Self, Error> {
        let count = usize::try_from(size).map_err(|_| Error::TooLarge { size })?;
        Ok(Self {
            space,
            dst,
            src,
            size: count,
            pins: None,
            started: false,
        })
    }

    /// GPU faults still use the ordinary guest PTE broker. No memory, frontend
    /// or coordinator mutex may be held across this potentially faulting copy.
    #[allow(unsafe_code)]
    pub fn execute(mut self) -> Result<(), Error> {
        if self.size == 0 {
            return Ok(());
        }
        {
            let mut memory = self
                .space
                .lock()
                .map_err(|_| failure(self.dst, self.size as u64))?;
            let size = self.size as u64;
            memory.ready()?;
            if !memory.readable(self.src, size) {
                return Err(Error::Unreadable {
                    addr: self.src.get(),
                    size,
                });
            }
            memory.thaw(self.dst, size)?;
            let source = memory
                .host
                .pin_cpu(self.src.get(), size, false)
                .map_err(|_| Error::Unreadable {
                    addr: self.src.get(),
                    size,
                })?;
            let destination = match memory.host.pin_cpu(self.dst.get(), size, true) {
                Ok(id) => id,
                Err(_) => {
                    memory.host.unpin(source);
                    return Err(Error::NotWritable {
                        addr: self.dst.get(),
                        size,
                    });
                }
            };
            self.pins = Some([source, destination]);
            // Host epochs precede any permission release. The history owner
            // preserves full batches and admits unguarded synchronous
            // destination runs; already-writable pages need no ioctl.
            memory.host.mark_cpu_dirty(self.dst.get(), self.size as u64);
            memory
                .host
                .prepare_cpu_copy_write(self.dst.get(), self.size as u64)
                .map_err(|failure| Error::Host {
                    what: "CPU copy write admission",
                    addr: failure.addr,
                    size: failure.size,
                })?;
        }
        self.started = true;
        // SAFETY: pins retain both mappings and their permissions through this
        // operation; the Arc retains their owner. No Rust guest RAM view is
        // formed, and ptr::copy preserves overlapping memmove semantics.
        unsafe { std::ptr::copy(self.src.as_host_ptr(), self.dst.as_host_ptr(), self.size) };
        Ok(())
    }
}

impl Drop for CpuMemoryCopy {
    fn drop(&mut self) {
        let Some(pins) = self.pins.take() else { return };
        let mut memory = self.space.lock().unwrap_or_else(|error| error.into_inner());
        // Bracket stores, including unwinding, before releasing mapping pins.
        // Native watch remains responsible for intervening generated stores.
        if self.started {
            memory.host.mark_cpu_dirty(self.dst.get(), self.size as u64);
        }
        for id in pins {
            memory.host.unpin(id);
        }
    }
}

fn failure(dst: GuestAddr, size: u64) -> Error {
    Error::Host {
        what: "CPU copy address-space lock poisoned",
        addr: dst.get(),
        size,
    }
}
