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

    fn include_run(&mut self, mut start: u64, mut end: u64) {
        if let Some((&before, &until)) = self.coverage.range(..=start).next_back() {
            if until == start {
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
        allocation_limit: u64,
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
        let end_page = (end - 1) / self.chunk + 1;
        let limit = if allocation_limit == 0 {
            u64::MAX
        } else {
            allocation_limit
        };
        while page < end_page {
            if let Some(covered) = self.covered_until(page) {
                page = covered;
                continue;
            }
            let next_coverage = self
                .coverage
                .range(page..)
                .next()
                .map_or(end_page, |(&start, _)| start.min(end_page));
            let at = page.checked_mul(self.chunk).ok_or(Error::Memory)?;
            let available_bytes = next_coverage
                .saturating_mul(self.chunk)
                .min(self.requirements.size)
                - at;
            let run_end = if available_bytes <= limit {
                next_coverage
            } else {
                next_coverage.min(page.saturating_add((limit / self.chunk).max(1)))
            };
            let run_bytes = run_end
                .saturating_mul(self.chunk)
                .min(self.requirements.size)
                - at;
            if run_bytes > limit || run_bytes == 0 {
                return Err(Error::Memory);
            }
            match self.admit_run(device, properties, page, run_end, run_bytes) {
                Ok(bind) => binds.push(bind),
                Err(memory::AllocationFailure::Vulkan(result))
                    if run_end > page + 1
                        && matches!(
                            result,
                            vk::Result::ERROR_OUT_OF_HOST_MEMORY
                                | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
                        ) =>
                {
                    static REPORTED: std::sync::Once = std::sync::Once::new();
                    REPORTED.call_once(|| eprintln!("vk sparse pool: large allocation refused ({result:?}); falling back to per-chunk allocation"));
                    for chunk in page..run_end {
                        let at = chunk * self.chunk;
                        let bytes = self.chunk.min(self.requirements.size - at);
                        binds.push(
                            self.admit_run(device, properties, chunk, chunk + 1, bytes)
                                .map_err(allocation_error)?,
                        );
                    }
                }
                Err(error) => return Err(allocation_error(error)),
            }
            page = run_end;
        }
        Ok(binds)
    }

    fn admit_run(
        &mut self,
        device: &ash::Device,
        properties: &vk::PhysicalDeviceMemoryProperties,
        start: u64,
        end: u64,
        bytes: u64,
    ) -> Result<vk::SparseMemoryBind, memory::AllocationFailure> {
        let requirements = vk::MemoryRequirements {
            size: bytes,
            ..self.requirements
        };
        let memory = memory::allocate_bound_raw(
            device,
            properties,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            vk::MemoryPropertyFlags::empty(),
            "sparse-pool-buffer",
            true,
            None,
        )?;
        // Allocations remain owned if a later allocation or bind fails.
        self.allocations.insert(start, (memory, bytes));
        self.include_run(start, end);
        self.physical += bytes;
        self.statistics.physical.fetch_add(bytes, Ordering::Relaxed);
        if end - start > 1 {
            static RUNS: AtomicU64 = AtomicU64::new(0);
            static AVOIDED: AtomicU64 = AtomicU64::new(0);
            let avoided = AVOIDED.fetch_add(end - start - 1, Ordering::Relaxed) + end - start - 1;
            let runs = RUNS.fetch_add(1, Ordering::Relaxed) + 1;
            if runs.is_power_of_two() {
                eprintln!(
                    "vk sparse pool: coalesced_allocations={runs} allocations_avoided={avoided} prepared_bind_entries_avoided={avoided}"
                );
            }
        }
        Ok(vk::SparseMemoryBind::default()
            .resource_offset(start * self.chunk)
            .size(bytes)
            .memory(memory))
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

fn allocation_error(failure: memory::AllocationFailure) -> Error {
    match failure {
        memory::AllocationFailure::Vulkan(vk::Result::ERROR_DEVICE_LOST) => Error::DeviceLost,
        _ => Error::Memory,
    }
}
