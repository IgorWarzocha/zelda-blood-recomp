//! Completed allocations only. Active recordings own their buffers.
use super::super::buffer::Buffer;
use super::{GameRenderer, submission::DeviceLifetime};
use crate::Error;
use ash::vk;
use std::collections::{BTreeMap, HashMap, VecDeque};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BUFFERS: usize = 4096;
const PRESSURE_KEEP_BYTES: u64 = 64 * 1024 * 1024;

fn capacity(size: u64) -> u64 {
    if size <= MAX_BYTES {
        size.max(256).next_power_of_two()
    } else {
        size
    }
}

fn activate(mut buffer: Buffer, size: u64) -> Buffer {
    buffer.size = size;
    buffer
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) enum Kind {
    Upload,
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
        if buffer.allocation_size > MAX_BYTES {
            buffer.destroy(device);
            return;
        }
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
            PRESSURE_KEEP_BYTES.saturating_sub(request).min(spare / 4)
        } else {
            return false;
        };
        self.trim_idle_buffers(keep)
    }

    pub(super) fn descriptor_heap_buffer(
        &self,
        physical: vk::PhysicalDevice,
        size: u64,
    ) -> Result<Buffer, Error> {
        self.acquire_buffer(physical, Kind::DescriptorHeap, size, |capacity| {
            Buffer::create(
                &self.logical.allocator,
                &self.logical.device,
                capacity,
                super::super::descriptor_heap::BUFFER_USAGE
                    | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                    | vk::BufferUsageFlags::UNIFORM_BUFFER
                    | vk::BufferUsageFlags::STORAGE_BUFFER,
                vk::MemoryPropertyFlags::DEVICE_LOCAL
                    | vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT,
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
        if self.reclaim_before_growth(physical, capacity) || kind == Kind::DescriptorHeap {
            let mut pool = self.buffer_pool.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(buffer) = pool.take(kind, capacity, false) {
                pool.hits += 1;
                drop(pool);
                return Ok(activate(buffer, size));
            }
        }
        let buffer = match allocate(capacity) {
            Err(Error::Memory) if self.reclaim_idle_buffers() => allocate(capacity)?,
            result => result?,
        };
        Ok(activate(buffer, size))
    }

    pub(super) fn recycle_buffer(&self, kind: Kind, buffer: Buffer) {
        self.buffer_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .put(&self.logical.device, kind, buffer);
    }
}

impl GameRenderer {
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
                Buffer::upload_staging(&self.logical.allocator, &self.logical.device, capacity)
            })
    }

    pub(super) fn defer_buffer_recycle(&mut self, kind: Kind, buffer: Buffer) {
        let lifetime = self.lifetime.clone();
        self.defer_release(move |_: &ash::Device| lifetime.recycle_buffer(kind, buffer));
    }
}
