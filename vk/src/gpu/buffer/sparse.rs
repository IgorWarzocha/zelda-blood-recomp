//! Stable buffer virtual addresses; physical chunks exist only after admission.
use super::*;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Default)]
pub(in crate::gpu) struct Statistics {
    pub logical: AtomicU64,
    pub physical: AtomicU64,
    pub buffers: AtomicU64,
    pub binds: AtomicU64,
}

pub(in crate::gpu) struct Pages {
    requirements: vk::MemoryRequirements,
    chunk: u64,
    allocations: BTreeMap<u64, (vk::DeviceMemory, u64)>,
    // Exact half-open chunk runs. Allocations only grow until destruction;
    // this indexes owned backing, not bind acceptance or GPU completion.
    coverage: BTreeMap<u64, u64>,
    statistics: Arc<Statistics>,
    logical: u64,
    physical: u64,
    pub(in crate::gpu) last_bind: u64,
}

impl Buffer {
    pub(in crate::gpu) fn sparse(
        device: &ash::Device,
        size: u64,
        usage: vk::BufferUsageFlags,
        statistics: Arc<Statistics>,
    ) -> Result<Self, Error> {
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .flags(vk::BufferCreateFlags::SPARSE_BINDING | vk::BufferCreateFlags::SPARSE_RESIDENCY)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let buffer = unsafe { device.create_buffer(&info, None) }.map_err(buffer_err)?;
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        if !requirements.alignment.is_power_of_two() || requirements.size < size {
            unsafe { device.destroy_buffer(buffer, None) };
            return Err(Error::Memory);
        }
        statistics.logical.fetch_add(size, Ordering::Relaxed);
        statistics.buffers.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            identity: crate::gpu::resource_identity::Identity::new(),
            recorded_use: None,
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory: vk::DeviceMemory::null(),
            size,
            capacity: size,
            allocation_size: 0,
            host_access: false,
            host_mapping: None,
            snapshot: false,
            cached_copy_source: false,
            shared_snapshot: std::mem::ManuallyDrop::new(None),
            imported: None,
            sparse: Some(Pages {
                requirements,
                chunk: requirements.alignment.max(4 * 1024 * 1024),
                allocations: BTreeMap::new(),
                coverage: BTreeMap::new(),
                statistics,
                logical: size,
                physical: 0,
                last_bind: 0,
            }),
            accounting: accounting::Allocation::new(accounting::Role::Sparse, 0),
        }
        .track_address(device, usage))
    }
}

impl Pages {
    pub(in crate::gpu) fn address_ranges(&self) -> Vec<(u64, u64, u64)> {
        use ash::vk::Handle;
        self.allocations
            .iter()
            .take(4096)
            .map(|(&page, &(memory, bytes))| (page * self.chunk, bytes, memory.as_raw()))
            .collect()
    }

    pub(in crate::gpu) fn physical_bytes(&self) -> u64 {
        self.physical
    }

    pub(in crate::gpu) fn allocation_count(&self) -> u64 {
        self.allocations.len() as u64
    }

    pub(in crate::gpu) fn covers(&self, offset: u64, size: u64) -> bool {
        let Some(end) = offset.checked_add(size).filter(|&end| end <= self.logical) else {
            return false;
        };
        if size == 0 {
            return true;
        }
        self.covered_until(offset / self.chunk)
            .is_some_and(|covered| (end - 1) / self.chunk < covered)
    }

    fn covered_until(&self, page: u64) -> Option<u64> {
        self.coverage
            .range(..=page)
            .next_back()
            .map(|(_, &end)| end)
            .filter(|&end| page < end)
    }

    fn include_page(&mut self, page: u64) {
        let mut start = page;
        let mut end = page + 1;
        if let Some((&before, &until)) = self.coverage.range(..=page).next_back() {
            if until == page {
                start = before;
                self.coverage.remove(&before);
            }
        }
        if let Some(until) = self.coverage.remove(&end) {
            end = until;
        }
        self.coverage.insert(start, end);
    }

    pub(in crate::gpu) fn prepare(
        &mut self,
        device: &ash::Device,
        properties: &vk::PhysicalDeviceMemoryProperties,
        offset: u64,
        size: u64,
    ) -> Result<Vec<vk::SparseMemoryBind>, Error> {
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= self.logical)
            .ok_or(Error::Memory)?;
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut binds = Vec::new();
        let mut page = offset / self.chunk;
        let last = (end - 1) / self.chunk;
        while page <= last {
            if let Some(covered) = self.covered_until(page) {
                page = covered;
                continue;
            }
            let at = page * self.chunk;
            let bytes = self.chunk.min(self.requirements.size - at);
            let requirements = vk::MemoryRequirements {
                size: bytes,
                ..self.requirements
            };
            let memory = memory::allocate_preferred(
                device,
                properties,
                requirements,
                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                vk::MemoryPropertyFlags::empty(),
                "sparse-pool-buffer",
                true,
            )?;
            // Keep even a failed bind's allocations owned until device teardown;
            // the caller latches the renderer fault instead of reusing this map.
            self.allocations.insert(page, (memory, bytes));
            self.include_page(page);
            self.physical += bytes;
            self.statistics.physical.fetch_add(bytes, Ordering::Relaxed);
            binds.push(
                vk::SparseMemoryBind::default()
                    .resource_offset(at)
                    .size(bytes)
                    .memory(memory),
            );
            page += 1;
        }
        Ok(binds)
    }

    pub(in crate::gpu) fn destroy(self, device: &ash::Device) {
        for (_, (memory, _)) in self.allocations {
            unsafe { device.free_memory(memory, None) }
        }
        self.statistics
            .physical
            .fetch_sub(self.physical, Ordering::Relaxed);
        self.statistics
            .logical
            .fetch_sub(self.logical, Ordering::Relaxed);
        self.statistics.buffers.fetch_sub(1, Ordering::Relaxed);
    }
}
