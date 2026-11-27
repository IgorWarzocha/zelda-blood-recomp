//! Completed allocations only. Active recordings and CPU tickets own their buffers.
use super::super::buffer::Buffer;
use super::{GameRenderer, submission::DeviceLifetime};
use crate::Error;
use ash::vk;
use std::collections::{BTreeMap, HashMap, VecDeque};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BUFFERS: usize = 4096;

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
    snapshot_arena: super::super::buffer::snapshot_arena::Arena,
    upload_arena: super::super::buffer::snapshot_arena::Arena,
    cached_copy_arena: super::super::buffer::snapshot_arena::Arena,
    readback_arena: super::super::buffer::snapshot_arena::Arena,
    descriptor_heap_arena: super::super::buffer::snapshot_arena::Arena,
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

    // Detach completed bins under the allocator lock; their Vulkan
    // destruction does not need to hold that lock.
    fn take_idle(&mut self) -> (HashMap<(Kind, u64), VecDeque<(u64, Buffer)>>, u64, usize) {
        self.idle_order.clear();
        (
            std::mem::take(&mut self.bins),
            std::mem::take(&mut self.bytes),
            std::mem::take(&mut self.count),
        )
    }

    fn trim_slabs(&mut self) -> bool {
        let mut released = self.snapshot_arena.trim_idle();
        released |= self.upload_arena.trim_idle();
        released |= self.cached_copy_arena.trim_idle();
        released |= self.readback_arena.trim_idle();
        released |= self.descriptor_heap_arena.trim_idle();
        released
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
        self.snapshot_arena.clear();
        self.upload_arena.clear();
        self.cached_copy_arena.clear();
        self.readback_arena.clear();
        self.descriptor_heap_arena.clear();
    }
}

impl DeviceLifetime {
    pub(super) fn reclaim_idle_buffers(&self) -> bool {
        let (bins, bytes, count) = match self.buffer_pool.try_lock() {
            Ok(mut pool) => pool.take_idle(),
            Err(_) => return false,
        };
        for (_, bin) in bins {
            for (_, buffer) in bin {
                buffer.destroy(&self.logical.device);
            }
        }
        // Dropping completed buffers can return the final slab lease.
        // Keep live slabs indexed, and never wait behind another allocator.
        let slabs = self.buffer_pool.try_lock().ok().is_some_and(|mut pool| pool.trim_slabs());
        if count != 0 || slabs {
            platform::frame_trace::event(
                "vk_buffer_pool_pressure",
                format_args!(
                    "edge=reclaim idle_buffers_released={count} idle_allocation_bytes={bytes} idle_slabs_released={slabs}"
                ),
            );
        }
        count != 0 || slabs
    }

    fn reclaim_before_growth(&self, physical: vk::PhysicalDevice, request: u64) {
        let (local, host) = self.runtime_memory_headroom(physical);
        let pressured = local.is_some_and(|[used, limit]| {
            limit.saturating_sub(used).saturating_sub(request) <= limit / 5
        }) || host.is_some_and(|available| available <= request.saturating_add(MAX_BYTES));
        if pressured && self.reclaim_idle_buffers() {
            platform::frame_trace::event(
                "vk_buffer_pool_pressure",
                format_args!("edge=growth request={request} local={local:?} host_available={host:?}"),
            );
        }
    }

    pub(super) fn descriptor_heap_buffer(
        &self,
        props: &vk::PhysicalDeviceMemoryProperties,
        physical: vk::PhysicalDevice,
        size: u64,
    ) -> Result<Buffer, Error> {
        let device = &self.logical.device;
        let capacity = capacity(size);
        let cached = self.buffer_pool.lock().unwrap_or_else(|p| p.into_inner())
            .acquire(Kind::DescriptorHeap, capacity);
        let buffer = match cached {
            Some(buffer) => buffer,
            None => {
                self.reclaim_before_growth(physical, capacity);
                let mut pool = self.buffer_pool.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(buffer) = pool.take(Kind::DescriptorHeap, capacity, false) {
                    pool.hits += 1;
                    return Ok(activate(buffer, size));
                }
                Buffer::descriptor_heap_in(
                    &mut pool.descriptor_heap_arena,
                    device,
                    props,
                    capacity,
                    super::super::descriptor_heap::BUFFER_USAGE
                        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                        | vk::BufferUsageFlags::UNIFORM_BUFFER
                        | vk::BufferUsageFlags::STORAGE_BUFFER,
                )?
            }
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
                .descriptor_heap_buffer(&self.adapter.memory, self.adapter.physical, size);
        }
        let capacity = capacity(size);
        let cached = self
            .lifetime
            .buffer_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .acquire(kind, capacity);
        let buffer = if let Some(buffer) = cached {
            buffer
        } else {
            let device = &self.logical.device;
            let props = &self.adapter.memory;
            self.lifetime.reclaim_before_growth(self.adapter.physical, capacity);
            match kind {
                Kind::Device => {
                    Buffer::device_local(device, props, capacity, self.native_buffer_usage())?
                }
                Kind::Snapshot => Buffer::snapshot_in(
                    &mut self
                        .lifetime
                        .buffer_pool
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .snapshot_arena,
                    device,
                    props,
                    capacity,
                    self.native_buffer_usage(),
                )?,
                Kind::Transfer => Buffer::device_local(
                    device,
                    props,
                    capacity,
                    vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
                )?,
                Kind::Upload => Buffer::upload_staging_in(
                    &mut self
                        .lifetime
                        .buffer_pool
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .upload_arena,
                    device,
                    props,
                    capacity,
                )?,
                Kind::CachedCopySource => Buffer::cached_copy_source_in(
                    &mut self
                        .lifetime
                        .buffer_pool
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .cached_copy_arena,
                    device,
                    props,
                    capacity,
                )?,
                Kind::Readback => Buffer::readback_in(
                    &mut self
                        .lifetime
                        .buffer_pool
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .readback_arena,
                    device,
                    props,
                    capacity,
                )?,
                Kind::DescriptorHeap => unreachable!(),
            }
        };
        Ok(activate(buffer, size))
    }

    pub(super) fn defer_buffer_recycle(&mut self, kind: Kind, buffer: Buffer) {
        let lifetime = self.lifetime.clone();
        self.defer_release(move |_| lifetime.recycle_buffer(kind, buffer));
    }
}
