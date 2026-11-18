//! Private CPU-captured inputs, not a mirror of mutable guest memory.
use super::{GameRenderer, buffer_pool::Kind};
use crate::Error;
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering};

impl GameRenderer {
    /// Publish a private, host-cached coherent transfer source. The buffer
    /// cannot serve as a device-address binding or a writable destination.
    /// False means no compatible cached mapping and no ID was installed.
    pub fn create_cached_copy_source(&mut self, id: u64, bytes: &[u8]) -> Result<bool, Error> {
        if self.buffers.contains_key(&id) || bytes.is_empty() {
            return Err(Error::Memory);
        }
        let kind = Kind::CachedCopySource;
        let buffer = match self.pooled_buffer(kind, bytes.len() as u64) {
            Ok(buffer) => buffer,
            Err(Error::Unsupported) => {
                static FALLBACK: std::sync::Once = std::sync::Once::new();
                FALLBACK.call_once(|| {
                    eprintln!("vk: immutable chunk copies lack a coherent host-cached transfer source; retaining ordinary snapshots and CPU originals")
                });
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = buffer.upload(&self.logical.device, 0, bytes) {
            self.lifetime.recycle_buffer(kind, buffer);
            return Err(error);
        }
        self.buffers.insert(id, buffer);
        Ok(true)
    }

    /// View the initialized transfer source without a device round trip.
    ///
    /// # Safety
    /// The caller must keep this ID on the immutable copy-source route:
    /// every recorded and future device access is a transfer read, and no
    /// CPU update occurs between initialization and completion-owned recycle.
    pub unsafe fn cached_copy_source_bytes(&self, id: u64) -> Result<&[u8], Error> {
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        // Shared renderer borrow excludes logical removal/recycling here.
        unsafe { buffer.cached_copy_source_bytes() }
    }

    /// Build one fresh native state arena containing internal physical pointers.
    /// The closure observes this allocation's BDA before any GPU use or public
    /// insertion; it cannot patch an older in-flight snapshot.
    pub fn create_addressed_snapshot_buffer(
        &mut self,
        id: u64,
        size: u64,
        fill: impl FnOnce(u64) -> Result<Vec<u8>, Error>,
    ) -> Result<(), Error> {
        let (buffer, kind, address, supported) = self.acquire_addressed_snapshot(id, size)?;
        let bytes = match fill(address) {
            Ok(bytes) if bytes.len() as u64 == size => bytes,
            Ok(_) => {
                self.lifetime.recycle_buffer(kind, buffer);
                return Err(Error::Memory);
            }
            Err(error) => {
                self.lifetime.recycle_buffer(kind, buffer);
                return Err(error);
            }
        };
        if supported {
            if let Err(error) = buffer.upload(&self.logical.device, 0, &bytes) {
                self.lifetime.recycle_buffer(kind, buffer);
                return Err(error);
            }
            self.buffers.insert(id, buffer);
        } else {
            report_ordered_fallback();
            self.buffers.insert(id, buffer);
            if let Err(error) = self.upload(id, 0, &bytes) {
                let _ = self.destroy_buffer(id);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Fill a fresh private arena directly before insertion or any GPU use.
    /// The sequential writer rejects overflow and incomplete initialization.
    pub fn create_filled_snapshot_buffer(
        &mut self,
        id: u64,
        size: u64,
        fill: impl FnOnce(u64, &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (mut buffer, kind, address, supported) = self.acquire_addressed_snapshot(id, size)?;
        if supported {
            if let Err(error) = buffer.fill_snapshot(size, |bytes| fill_bytes(bytes, address, fill))
            {
                self.lifetime.recycle_buffer(kind, buffer);
                return Err(error);
            }
            self.buffers.insert(id, buffer);
        } else {
            let length = match usize::try_from(size) {
                Ok(length) => length,
                Err(_) => {
                    self.lifetime.recycle_buffer(kind, buffer);
                    return Err(Error::Memory);
                }
            };
            let mut bytes = Vec::with_capacity(length);
            bytes.resize_with(length, std::mem::MaybeUninit::<u8>::uninit);
            if let Err(error) = fill_bytes(&mut bytes, address, fill) {
                self.lifetime.recycle_buffer(kind, buffer);
                return Err(error);
            }
            // The sequential writer checked complete initialization before
            // any initialized view or ordinary ordered upload can observe bytes.
            let initialized =
                unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), bytes.len()) };
            report_ordered_fallback();
            self.buffers.insert(id, buffer);
            if let Err(error) = self.upload(id, 0, initialized) {
                let _ = self.destroy_buffer(id);
                return Err(error);
            }
        }
        report_fresh_fill(supported, size);
        Ok(())
    }

    fn acquire_addressed_snapshot(
        &self,
        id: u64,
        size: u64,
    ) -> Result<(super::super::buffer::Buffer, Kind, u64, bool), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if size == 0 || self.buffers.contains_key(&id) || !self.logical.buffer_device_address {
            return Err(Error::Memory);
        }
        let flags = vk::MemoryPropertyFlags::DEVICE_LOCAL
            | vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT;
        let supported = self.adapter.memory.memory_types
            [..self.adapter.memory.memory_type_count as usize]
            .iter()
            .any(|ty| ty.property_flags.contains(flags));
        let kind = if supported {
            Kind::Snapshot
        } else {
            Kind::Device
        };
        let buffer = self.pooled_buffer(kind, size)?;
        let info = vk::BufferDeviceAddressInfo::default().buffer(buffer.buffer);
        let address = unsafe { self.logical.device.get_buffer_device_address(&info) };
        if address == 0 {
            self.lifetime.recycle_buffer(kind, buffer);
            return Err(Error::Memory);
        }
        Ok((buffer, kind, address, supported))
    }

    /// Populate a fresh private allocation before any GPU use. Never use this
    /// to update an existing buffer: ordinary upload preserves ordered writes.
    /// Mixed uniforms may subsequently overlay GPU-owned ranges via queued copy.
    pub fn create_snapshot_buffer(&mut self, id: u64, bytes: &[u8]) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.buffers.contains_key(&id) {
            return Err(Error::Memory);
        }
        let flags = vk::MemoryPropertyFlags::DEVICE_LOCAL
            | vk::MemoryPropertyFlags::HOST_VISIBLE
            | vk::MemoryPropertyFlags::HOST_COHERENT;
        let supported = self.adapter.memory.memory_types
            [..self.adapter.memory.memory_type_count as usize]
            .iter()
            .any(|ty| ty.property_flags.contains(flags));
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| {
            eprintln!(
                "vk.snapshot coherent_device_local={supported} path={}",
                if supported {
                    "direct-private-mapped"
                } else {
                    "ordered-transfer-capability-fallback"
                }
            )
        });
        let size = bytes.len().max(16) as u64;
        if !supported {
            self.create_buffer(id, size)?;
            if let Err(error) = self.upload(id, 0, bytes) {
                // Retire through the existing completion path if recording
                // failed after retaining a reference to the destination.
                let _ = self.destroy_buffer(id);
                return Err(error);
            }
            return Ok(());
        }
        let buffer = self.pooled_buffer(Kind::Snapshot, size)?;
        if let Err(error) = buffer.upload(&self.logical.device, 0, bytes) {
            self.lifetime.recycle_buffer(Kind::Snapshot, buffer);
            return Err(error);
        }
        // Host-coherent writes finish before queue submission, which performs
        // the host->device domain operation. No in-flight allocation is reused:
        // destroy_buffer returns it to this distinct bin only after completion.
        self.buffers.insert(id, buffer);
        static COUNT: AtomicU64 = AtomicU64::new(0);
        static BYTES: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        let total = BYTES.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
        if n.is_power_of_two() {
            eprintln!(
                "vk.snapshot direct_buffers={n} captured_bytes={total} avoided_staging_copies={n}"
            );
        }
        Ok(())
    }
}

fn report_ordered_fallback() {
    static REPORTED: std::sync::Once = std::sync::Once::new();
    REPORTED.call_once(|| eprintln!("vk: native state arenas use ordered transfer: coherent device-local host mapping unavailable"));
}

fn report_fresh_fill(direct: bool, bytes: u64) {
    static FILLS: AtomicU64 = AtomicU64::new(0);
    static DIRECT: AtomicU64 = AtomicU64::new(0);
    static TRANSFER: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    if direct {
        DIRECT.fetch_add(1, Ordering::Relaxed);
    } else {
        TRANSFER.fetch_add(1, Ordering::Relaxed);
    }
    BYTES.fetch_add(bytes, Ordering::Relaxed);
    let n = FILLS.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        let direct = DIRECT.load(Ordering::Relaxed);
        eprintln!(
            "vk.snapshot fresh_state fills={n} direct_mapped_fills={direct} transfer_fills={} bytes_written={}; fresh unpublished arena, actual uses and completion-owned reuse retained",
            TRANSFER.load(Ordering::Relaxed),
            BYTES.load(Ordering::Relaxed),
        );
    }
}

fn fill_bytes(
    bytes: &mut [std::mem::MaybeUninit<u8>],
    address: u64,
    fill: impl FnOnce(u64, &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut written = 0usize;
    fill(address, &mut |part| {
        let end = written
            .checked_add(part.len())
            .filter(|&end| end <= bytes.len())
            .ok_or(Error::Memory)?;
        // No initialized slice is formed over fresh mapped or CPU storage.
        // Each accepted write initializes the next disjoint bounded interval.
        unsafe {
            std::ptr::copy_nonoverlapping(
                part.as_ptr(),
                bytes.as_mut_ptr().add(written).cast::<u8>(),
                part.len(),
            );
        }
        written = end;
        Ok(())
    })?;
    if written != bytes.len() {
        return Err(Error::Memory);
    }
    Ok(())
}
