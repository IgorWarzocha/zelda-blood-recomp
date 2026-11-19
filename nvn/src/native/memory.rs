use super::Error;
use crate::native::DeviceSession;
use std::sync::Mutex;

pub(super) struct CpuMemory<'a>(pub &'a Mutex<::memory::AddressSpace>);

impl CpuMemory<'_> {
    /// Used only under an exact canonical producer lease. A miss (such as
    /// crossing canonical views) falls back to normal CPU admission and read.
    pub(super) fn try_canonical_read(
        &self,
        address: u64,
        size: usize,
    ) -> Result<Option<Vec<u8>>, Error> {
        let mut bytes = vec![0; size];
        self.access("canonical-operand", address, size, |memory| {
            Ok(memory
                .canonical_read(::memory::GuestAddr::new(address), &mut bytes)
                .ok()
                .map(|()| bytes))
        })
    }

    pub(super) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; size];
        self.access("read", address, size, |memory| {
            memory
                .read(::memory::GuestAddr::new(address), &mut bytes)
                .map_err(|detail| {
                    Error::Memory { address, size }.context(format!("guest CPU read: {detail:?}"))
                })
        })?;
        Ok(bytes)
    }

    // The caller retains the ordinary CPU operand reservation. Keep fresh read
    // and write authority under one mapping owner; this is not a cached verdict
    // or an atomic guest RMW. Native guest stores may still race the two copies.
    pub(super) fn update_scalar(
        &self,
        address: u64,
        size: usize,
        update: impl FnOnce(u64) -> u64,
    ) -> Result<(), Error> {
        self.access("read_modify_write", address, size, |memory| {
            let mut bytes = [0; 8];
            memory
                .read(::memory::GuestAddr::new(address), &mut bytes[..size])
                .map_err(|detail| {
                    Error::Memory { address, size }.context(format!("guest CPU read: {detail:?}"))
                })?;
            let value = update(u64::from_le_bytes(bytes));
            memory
                .write(
                    ::memory::GuestAddr::new(address),
                    &value.to_le_bytes()[..size],
                )
                .map_err(|detail| {
                    Error::Memory { address, size }.context(format!("guest CPU write: {detail:?}"))
                })
        })
    }

    pub(super) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), Error> {
        let size = bytes.len();
        self.access("write", address, size, |memory| {
            memory
                .write(::memory::GuestAddr::new(address), bytes)
                .map_err(|detail| {
                    Error::Memory { address, size }.context(format!("guest CPU write: {detail:?}"))
                })
        })
    }

    fn access<T>(
        &self,
        operation: &'static str,
        address: u64,
        size: usize,
        body: impl FnOnce(&mut ::memory::AddressSpace) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // Declare the observer before the original guard so unwinding releases
        // the mutex before reporting release. No added acquisition or try-lock.
        let mut trace = LockTrace::begin(self.0, operation, address, size);
        let mut memory = self.0.lock().map_err(|_| Error::Memory { address, size })?;
        if let Some(trace) = &mut trace {
            trace.acquired = true;
            trace.event("acquired");
        }
        let result = body(&mut memory);
        drop(memory);
        drop(trace);
        result
    }
}

struct LockTrace {
    base: usize,
    operation: &'static str,
    address: u64,
    size: usize,
    acquired: bool,
}

impl LockTrace {
    fn begin(
        mutex: &Mutex<::memory::AddressSpace>,
        operation: &'static str,
        address: u64,
        size: usize,
    ) -> Option<Self> {
        platform::frame_trace::active().then(|| {
            let trace = Self {
                base: std::ptr::from_ref(mutex) as usize,
                operation,
                address,
                size,
                acquired: false,
            };
            trace.event("wait");
            trace
        })
    }

    fn event(&self, phase: &'static str) {
        // BASE is the Rust mutex identity, not an asserted futex-word address.
        // The trace writer supplies actual TID and CLOCK_MONOTONIC timestamp.
        platform::frame_trace::tail(
            "nvn_cpu_memory_lock",
            format_args!(
                "phase={phase} memory_mutex_BASE={:#x} operation={} address={:#x} bytes={}",
                self.base, self.operation, self.address, self.size
            ),
        );
    }
}

impl Drop for LockTrace {
    fn drop(&mut self) {
        self.event(if self.acquired { "released" } else { "failed" });
    }
}

impl DeviceSession {
    pub(super) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, Error> {
        CpuMemory(&self.shared.memory).read(address, size)
    }

    pub(super) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), Error> {
        CpuMemory(&self.shared.memory).write(address, bytes)
    }
}

pub(super) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
