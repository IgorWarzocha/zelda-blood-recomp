//! Private CPU-captured inputs, not a mirror of mutable guest memory.
use super::{GameRenderer, buffer_pool::Kind};
use crate::Error;
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering};

impl GameRenderer {
    /// Build one fresh native state arena containing internal physical pointers.
    /// The closure observes this allocation's BDA before any GPU use or public
    /// insertion; it cannot patch an older in-flight snapshot.
    pub fn create_addressed_snapshot_buffer(
        &mut self,
        id: u64,
        size: u64,
        fill: impl FnOnce(u64) -> Result<Vec<u8>, Error>,
    ) -> Result<(), Error> {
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
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("vk: native state arenas use ordered transfer: coherent device-local host mapping unavailable"));
            self.buffers.insert(id, buffer);
            if let Err(error) = self.upload(id, 0, &bytes) {
                let _ = self.destroy_buffer(id);
                return Err(error);
            }
        }
        Ok(())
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
