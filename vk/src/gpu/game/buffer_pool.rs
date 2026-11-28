//! Completed allocations only. Active recordings and CPU tickets own their buffers.
use super::super::buffer::Buffer;
use super::{GameRenderer, submission::DeviceLifetime};
use crate::Error;
use ash::vk;
use std::collections::{BTreeMap, HashMap, VecDeque};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BUFFERS: usize = 4096;
// Keep a completed working set under the advisory local reserve. A
// genuine allocation failure or shortage can still reclaim all of it.
const PRESSURE_KEEP_BYTES: u64 = 64 * 1024 * 1024;

fn capacity(size: u64) -> u64 {
    // Bucket only cache-sized allocations. Preserve the exact bound range.
    if size <= MAX_BYTES {
        size.max(256).next_power_of_two()
    } else {
        size
    }
}

fn activate(mut buffer: Buffer, size: u64) -> Buffer {
    buffer.size = size;
    super::super::buffer::address_ledger::refresh(&buffer, None, "active");
    buffer
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) enum Kind {
    Device,
    Snapshot,
    Transfer,
    Upload,
    CachedCopySource,
    Readback,
    DescriptorHeap,
}

#[derive(Default)]
pub(super) struct BufferPool {
    bins: HashMap<(Kind, u64), VecDeque<(u64, Buffer)>>,
    idle_order: BTreeMap<u64, (Kind, u64)>,
    next_age: u64,
    bytes: u64,
    count: usize,
    requests: u64,
    hits: u64,
}

impl BufferPool {
    fn acquire(&mut self, kind: Kind, capacity: u64) -> Option<Buffer> {
        let buffer = self.take(kind, capacity, false);
        self.requests += 1;
        self.hits += u64::from(buffer.is_some());
        if self.requests == 1 || self.requests % 4096 == 0 {
            eprintln!(
                "vk buffer pool: requests={} reused={} misses={} idle_bytes={} idle_buffers={} budget_bytes={MAX_BYTES}",
                self.requests,
                self.hits,
                self.requests - self.hits,
                self.bytes,
                self.count
            );
        }
        buffer
    }

    fn take(&mut self, kind: Kind, capacity: u64, oldest: bool) -> Option<Buffer> {
        let key = (kind, capacity);
        let bin = self.bins.get_mut(&key)?;
        let (age, buffer) = if oldest {
            bin.pop_front()?
        } else {
            bin.pop_back()?
        };
        if bin.is_empty() {
            self.bins.remove(&key);
        }
        self.bytes -= buffer.allocation_size;
        self.count -= 1;
        self.idle_order.remove(&age);
        Some(buffer)
    }

    fn put(&mut self, device: &ash::Device, kind: Kind, buffer: Buffer) {
        if buffer.is_imported() || buffer.is_sparse() || buffer.allocation_size > MAX_BYTES {
            buffer.destroy(device);
            return;
        }
        // Keep the bound on real VkMemoryRequirements bytes, not logical spans.
        // Count pressure from tiny roots must not always evict warm staging
        // buffers. Reuse the newest matching size; evict the oldest idle owner.
        while self.bytes + buffer.allocation_size > MAX_BYTES || self.count >= MAX_BUFFERS {
            let key = self.idle_order.first_key_value().map(|(_, key)| *key);
            let Some((old_kind, capacity)) = key else {
                break;
            };
            if let Some(old) = self.take(old_kind, capacity, true) {
                old.destroy(device);
            }
        }
        self.bytes += buffer.allocation_size;
        self.count += 1;
        let age = self.next_age;
        self.next_age = age.checked_add(1).expect("buffer pool idle age exhausted");
        let key = (kind, buffer.capacity);
        self.idle_order.insert(age, key);
        self.bins.entry(key).or_default().push_back((age, buffer));
    }

    // Return only completed objects, starting from the oldest reuse candidate.
    // These are lease bytes, not a promise that VMA returned a physical block.
    fn detach_excess(&mut self, keep: u64) -> (Vec<Buffer>, u64) {
        let before = self.bytes;
        if keep == 0 && before != 0 {
            self.idle_order.clear();
            self.bytes = 0;
            self.count = 0;
            let expired = std::mem::take(&mut self.bins)
                .into_values()
                .flatten()
                .map(|(_, buffer)| buffer)
                .collect();
            return (expired, before);
        }
        let mut expired = Vec::new();
        while self.bytes > keep {
            let (_, &(kind, capacity)) = self.idle_order.first_key_value().unwrap();
            expired.push(self.take(kind, capacity, true).unwrap());
        }
        (expired, before - self.bytes)
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        for (_, bin) in self.bins.drain() {
            for (_, buffer) in bin {
                buffer.destroy(device);
            }
        }
        self.bytes = 0;
        self.count = 0;
        self.idle_order.clear();
    }
}

impl DeviceLifetime {
    pub(super) fn reclaim_idle_buffers(&self) -> bool {
        self.trim_idle_buffers(0)
    }

    fn trim_idle_buffers(&self, keep: u64) -> bool {
        let (expired, bytes) = match self.buffer_pool.try_lock() {
            Ok(mut pool) => pool.detach_excess(keep),
            Err(_) => return false,
        };
        let count = expired.len();
        for buffer in expired {
            buffer.destroy(&self.logical.device);
        }
        if count != 0 {
            platform::frame_trace::event(
                "vk_buffer_pool_pressure",
                format_args!(
                    "edge=reclaim idle_buffers_released={count} idle_allocation_bytes={bytes} keep_bytes={keep}"
                ),
            );
        }
        count != 0
    }

    fn reclaim_before_growth(&self, physical: vk::PhysicalDevice, request: u64) -> bool {
        let (local, host) = self.runtime_memory_headroom(physical);
        let keep = if host.is_some_and(|available| available <= request.saturating_add(MAX_BYTES)) {
            0
        } else if let Some([used, limit]) = local {
            let spare = limit.saturating_sub(used).saturating_sub(request);
            if spare > (limit / 10).min(1024 * 1024 * 1024) {
                return false;
            }
            // Never shield the reserve from a large or genuinely tight
            // request. Small misses cannot drain it merely because the
            // same advisory sample remains below the advisory threshold.
            PRESSURE_KEEP_BYTES.saturating_sub(request).min(spare / 4)
        } else {
            return false;
        };
        let reclaimed = self.trim_idle_buffers(keep);
        if reclaimed {
            platform::frame_trace::event(
                "vk_buffer_pool_pressure",
                format_args!(
                    "edge=growth request={request} local={local:?} host_available={host:?} keep_bytes={keep}"
                ),
            );
        }
        reclaimed
    }

    pub(super) fn descriptor_heap_buffer(
        &self,
        physical: vk::PhysicalDevice,
        size: u64,
    ) -> Result<Buffer, Error> {
        self.acquire_buffer(physical, Kind::DescriptorHeap, size, |capacity| {
            Buffer::snapshot(
                &self.logical.allocator,
                &self.logical.device,
                capacity,
                super::super::descriptor_heap::BUFFER_USAGE
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                    | vk::BufferUsageFlags::UNIFORM_BUFFER
                    | vk::BufferUsageFlags::STORAGE_BUFFER,
            )
        })
    }

    fn acquire_buffer(
        &self,
        physical: vk::PhysicalDevice,
        kind: Kind,
        size: u64,
        allocate: impl Fn(u64) -> Result<Buffer, Error>,
    ) -> Result<Buffer, Error> {
        let capacity = capacity(size);
        let cached = self
            .buffer_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .acquire(kind, capacity);
        if let Some(buffer) = cached {
            return Ok(activate(buffer, size));
        }
        // While this required request was sampling or reclaiming, a
        // completed matching object may have reached its original bin.
        if self.reclaim_before_growth(physical, capacity) || kind == Kind::DescriptorHeap {
            let mut pool = self.buffer_pool.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(buffer) = pool.take(kind, capacity, false) {
                pool.hits += 1;
                drop(pool);
                return Ok(activate(buffer, size));
            }
        }
        // Required work still uses actual allocation as authority. Retry
        // just once, only when completed backing was actually detached.
        let buffer = match allocate(capacity) {
            Err(Error::Memory) if self.reclaim_idle_buffers() => allocate(capacity)?,
            result => result?,
        };
        Ok(activate(buffer, size))
    }

    /// Only call at the existing deferred-release boundary, or after the final
    /// readback Storage Arc dies. A submitted token alone is not sufficient.
    pub(super) fn recycle_buffer(&self, kind: Kind, buffer: Buffer) {
        super::super::buffer::address_ledger::state(
            buffer.identity,
            if buffer.is_sparse() {
                "main-use-completed-await-sparse-bind"
            } else {
                "physically-completed-recycle"
            },
        );
        if buffer.is_sparse() {
            self.retire_sparse(buffer);
            return;
        }
        self.buffer_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .put(&self.logical.device, kind, buffer);
    }
}

impl GameRenderer {
    pub(super) fn native_buffer_usage(&self) -> vk::BufferUsageFlags {
        vk::BufferUsageFlags::UNIFORM_BUFFER
            | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
            | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
            | vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::TRANSFER_DST
            | vk::BufferUsageFlags::INDIRECT_BUFFER
            | vk::BufferUsageFlags::VERTEX_BUFFER
            | vk::BufferUsageFlags::INDEX_BUFFER
            | if self.logical.buffer_device_address {
                vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
            } else {
                vk::BufferUsageFlags::empty()
            }
    }

    pub(super) fn pooled_buffer(&self, kind: Kind, size: u64) -> Result<Buffer, Error> {
        if size == 0 || self.is_faulted() {
            return Err(if size == 0 {
                Error::Memory
            } else {
                Error::Device
            });
        }
        if kind == Kind::DescriptorHeap {
            if self.logical.native_graphics.is_none() {
                return Err(Error::Unsupported);
            }
            return self
                .lifetime
                .descriptor_heap_buffer(self.adapter.physical, size);
        }
        self.lifetime
            .acquire_buffer(self.adapter.physical, kind, size, |capacity| {
                let device = &self.logical.device;
                let allocator = &self.logical.allocator;
                match kind {
                    Kind::Device => Buffer::device_local(
                        allocator,
                        device,
                        capacity,
                        self.native_buffer_usage(),
                    ),
                    Kind::Snapshot => {
                        Buffer::snapshot(allocator, device, capacity, self.native_buffer_usage())
                    }
                    Kind::Transfer => Buffer::device_local(
                        allocator,
                        device,
                        capacity,
                        vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
                    ),
                    Kind::Upload => Buffer::upload_staging(allocator, device, capacity),
                    Kind::CachedCopySource => {
                        Buffer::cached_copy_source(allocator, device, capacity)
                    }
                    Kind::Readback => Buffer::readback(allocator, device, capacity),
                    Kind::DescriptorHeap => unreachable!(),
                }
            })
    }

    pub(super) fn defer_buffer_recycle(&mut self, kind: Kind, buffer: Buffer) {
        let lifetime = self.lifetime.clone();
        self.defer_release(move |_| lifetime.recycle_buffer(kind, buffer));
    }
}
