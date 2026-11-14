//! Bulk guest access retains mappings, never the address-space mutex.
use super::AddressSpace;
use crate::{Error, GuestAddr};
use std::sync::{Arc, Mutex};

/// A checked overlap-safe CPU copy over the original guest mappings.
/// The caller retains GPU CPU-visibility admission through `execute`.
pub struct CpuMemoryCopy {
    space: Arc<Mutex<AddressSpace>>,
    dst: GuestAddr,
    src: GuestAddr,
    size: usize,
    pins: Vec<u64>,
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
        let mut pins = Vec::with_capacity(2);
        if size != 0 {
            let mut memory = space.lock().map_err(|_| failure(dst, size))?;
            memory.ready()?;
            if !memory.readable(src, size) {
                return Err(Error::Unreadable {
                    addr: src.get(),
                    size,
                });
            }
            memory.thaw(dst, size)?;
            let source =
                memory
                    .host
                    .pin_cpu(src.get(), size, false)
                    .map_err(|_| Error::Unreadable {
                        addr: src.get(),
                        size,
                    })?;
            let destination = match memory.host.pin_cpu(dst.get(), size, true) {
                Ok(id) => id,
                Err(_) => {
                    memory.host.unpin(source);
                    return Err(Error::NotWritable {
                        addr: dst.get(),
                        size,
                    });
                }
            };
            pins.extend([source, destination]);
        }
        Ok(Self {
            space,
            dst,
            src,
            size: count,
            pins,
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
            // Host epochs precede any permission release. The history owner
            // preserves full batches and admits only newly saved, unguarded
            // destination pages; ordinary copies add no permission ioctl.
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
        if self.pins.is_empty() {
            return;
        }
        let mut memory = self.space.lock().unwrap_or_else(|error| error.into_inner());
        // Bracket stores, including unwinding, before releasing mapping pins.
        // Native watch remains responsible for intervening generated stores.
        if self.started {
            memory.host.mark_cpu_dirty(self.dst.get(), self.size as u64);
        }
        for id in self.pins.drain(..) {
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
