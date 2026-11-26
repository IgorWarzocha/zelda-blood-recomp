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
    pub made: AtomicU64,
}

pub(in crate::gpu) struct Pages {
    requirements: vk::MemoryRequirements,
    chunk: u64,
    allocations: BTreeMap<u64, (super::memory::GpuAllocation, u64)>,
    // Exact half-open chunk runs. Allocations only grow until destruction;
    // this indexes owned backing, not bind acceptance or GPU completion.
    coverage: BTreeMap<u64, u64>,
    statistics: Arc<Statistics>,
    logical: u64,
    physical: u64,
    pub(in crate::gpu) last_bind: u64,
    /// Sparse-timeline value that must complete before this VkBuffer is destroyed.
    /// A reused virtual address keeps the unbind that emptied its previous owner.
    pub(in crate::gpu) retire_after: u64,
    usage: vk::BufferUsageFlags,
}

/// A sparse VkBuffer whose device memory has been detached. The virtual
/// address stays alive for another pool of the same size and usage.
pub(in crate::gpu) struct KeptVa {
    pub buffer: vk::Buffer,
    pub size: u64,
    pub requirements: vk::MemoryRequirements,
    pub chunk: u64,
    pub usage: vk::BufferUsageFlags,
    pub statistics: Arc<Statistics>,
    pub accounting: super::accounting::Allocation,
    pub identity: crate::gpu::resource_identity::Identity,
    pub unbind: u64,
}

impl KeptVa {
    pub(in crate::gpu) fn destroy(
        self,
        device: &ash::Device,
        memories: Vec<super::memory::GpuAllocation>,
    ) {
        crate::gpu::buffer::address_ledger::state(self.identity, "destroyed");
        unsafe { device.destroy_buffer(self.buffer, None) };
        drop(memories);
        self.statistics
            .logical
            .fetch_sub(self.size, Ordering::Relaxed);
        self.statistics.buffers.fetch_sub(1, Ordering::Relaxed);
        let mut accounting = self.accounting;
        accounting.release();
    }
}

impl Buffer {
    pub(in crate::gpu) fn into_sparse_va(
        mut self,
    ) -> (
        KeptVa,
        Vec<vk::SparseMemoryBind>,
        Vec<super::memory::GpuAllocation>,
        super::accounting::Allocation,
        u64,
    ) {
        crate::gpu::buffer::address_ledger::state(self.identity, "sparse-va-kept");
        let mut pages = self.sparse.take().expect("sparse virtual address");
        let (unbinds, memories, physical) = pages.detach_backing();
        let physical_charge = self.accounting.detach_physical();
        let kept = KeptVa {
            buffer: self.buffer,
            size: self.size,
            requirements: pages.requirements,
            chunk: pages.chunk,
            usage: pages.usage,
            statistics: pages.statistics.clone(),
            accounting: std::mem::replace(
                &mut self.accounting,
                super::accounting::Allocation::inert(),
            ),
            identity: self.identity,
            unbind: pages.retire_after,
        };
        self.buffer = vk::Buffer::null();
        (kept, unbinds, memories, physical_charge, physical)
    }

    pub(in crate::gpu) fn adopt_sparse(device: &ash::Device, kept: KeptVa) -> Self {
        let old = kept.identity;
        let usage = kept.usage;
        let buffer = Self {
            identity: crate::gpu::resource_identity::Identity::new(),
            recorded_use: None,
            buffer: kept.buffer,
            device_address: std::sync::OnceLock::new(),
            memory: vk::DeviceMemory::null(),
            memory_offset: 0,
            owner: None,
            size: kept.size,
            capacity: kept.size,
            allocation_size: 0,
            host_access: false,
            host_mapping: None,
            snapshot: false,
            cached_copy_source: false,
            imported: None,
            sparse: Some(Pages {
                requirements: kept.requirements,
                chunk: kept.chunk,
                allocations: BTreeMap::new(),
                coverage: BTreeMap::new(),
                statistics: kept.statistics,
                logical: kept.size,
                physical: 0,
                last_bind: 0,
                retire_after: kept.unbind,
                usage,
            }),
            accounting: kept.accounting,
        }
        .track_address(device, usage);
        crate::gpu::buffer::address_ledger::state(old, "destroyed");
        buffer
    }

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
        statistics.made.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            identity: crate::gpu::resource_identity::Identity::new(),
            recorded_use: None,
            buffer,
            device_address: std::sync::OnceLock::new(),
            memory: vk::DeviceMemory::null(),
            memory_offset: 0,
            owner: None,
            size,
            capacity: size,
            allocation_size: 0,
            host_access: false,
            host_mapping: None,
            snapshot: false,
            cached_copy_source: false,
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
                retire_after: 0,
                usage,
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
            .map(|(&page, (memory, bytes))| (page * self.chunk, *bytes, memory.memory.as_raw()))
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
        allocator: &super::memory::DeviceAllocator,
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
            match self.admit_run(allocator, page, run_end, run_bytes) {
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
                            self.admit_run(allocator, chunk, chunk + 1, bytes)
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
        allocator: &memory::DeviceAllocator,
        start: u64,
        end: u64,
        bytes: u64,
    ) -> Result<vk::SparseMemoryBind, memory::AllocationFailure> {
        let requirements = vk::MemoryRequirements {
            size: bytes,
            ..self.requirements
        };
        let memory = allocator
            .allocate_linear(
                requirements,
                memory::Request {
                    required: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    preferred: vk::MemoryPropertyFlags::empty(),
                    memory_type_bits: requirements.memory_type_bits,
                    dedicated: false,
                    map: false,
                },
            )
            .map_err(memory::AllocationFailure::Vulkan)?;
        let handle = memory.memory;
        let memory_offset = memory.offset;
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
            .memory(handle)
            .memory_offset(memory_offset))
    }

    /// Drop committed pages from this virtual address. The caller unbinds them
    /// on the sparse queue, then frees the device memory only after that unbind.
    /// The returned byte count stays in `statistics.physical` until that free.
    pub(in crate::gpu) fn detach_backing(
        &mut self,
    ) -> (
        Vec<vk::SparseMemoryBind>,
        Vec<super::memory::GpuAllocation>,
        u64,
    ) {
        let mut binds = Vec::with_capacity(self.allocations.len());
        let mut memories = Vec::with_capacity(self.allocations.len());
        for (page, (memory, bytes)) in std::mem::take(&mut self.allocations) {
            binds.push(
                vk::SparseMemoryBind::default()
                    .resource_offset(page * self.chunk)
                    .size(bytes)
                    .memory(vk::DeviceMemory::null()),
            );
            memories.push(memory);
        }
        let physical = self.physical;
        self.physical = 0;
        (binds, memories, physical)
    }

    pub(in crate::gpu) fn destroy(self, device: &ash::Device) {
        let _ = device;
        drop(self.allocations);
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
