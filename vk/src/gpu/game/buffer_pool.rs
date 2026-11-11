//! Completed allocations only. Active recordings and CPU tickets own their buffers.
use super::super::buffer::Buffer;
use super::{GameRenderer, submission::DeviceLifetime};
use crate::Error;
use ash::vk;
use std::collections::HashMap;

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_BUFFERS: usize = 4096;

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) enum Kind {
    Device,
    Snapshot,
    Transfer,
    Upload,
    Readback,
    DescriptorHeap,
}

#[derive(Default)]
pub(super) struct BufferPool {
    bins: HashMap<(Kind, u64), Vec<Buffer>>,
    bytes: u64,
    count: usize,
    requests: u64,
    hits: u64,
}

impl BufferPool {
    fn acquire(&mut self, kind: Kind, capacity: u64) -> Option<Buffer> {
        let buffer = self.take(kind, capacity);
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

    fn take(&mut self, kind: Kind, capacity: u64) -> Option<Buffer> {
        let key = (kind, capacity);
        let bin = self.bins.get_mut(&key)?;
        let buffer = bin.pop()?;
        if bin.is_empty() {
            self.bins.remove(&key);
        }
        self.bytes -= buffer.allocation_size;
        self.count -= 1;
        Some(buffer)
    }

    fn put(&mut self, device: &ash::Device, kind: Kind, buffer: Buffer) {
        if buffer.is_imported() || buffer.allocation_size > MAX_BYTES {
            buffer.destroy(device);
            return;
        }
        // Keep the bound on real VkMemoryRequirements bytes, not logical spans.
        // Evict the largest idle allocation first, never a live GPU/CPU owner.
        while self.bytes + buffer.allocation_size > MAX_BYTES || self.count >= MAX_BUFFERS {
            let key = self
                .bins
                .keys()
                .max_by_key(|(_, capacity)| *capacity)
                .copied();
            let Some((old_kind, capacity)) = key else {
                break;
            };
            if let Some(old) = self.take(old_kind, capacity) {
                old.destroy(device);
            }
        }
        self.bytes += buffer.allocation_size;
        self.count += 1;
        self.bins
            .entry((kind, buffer.capacity))
            .or_default()
            .push(buffer);
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        for (_, bin) in self.bins.drain() {
            for buffer in bin {
                buffer.destroy(device);
            }
        }
        self.bytes = 0;
        self.count = 0;
    }
}

impl DeviceLifetime {
    /// Only call at the existing deferred-release boundary, or after the final
    /// readback Storage Arc dies. A submitted token alone is not sufficient.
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
        // Bucket only cache-sized allocations. Preserve the exact guest-visible
        // size; spare capacity must never enlarge descriptor or copy ranges.
        let capacity = if size <= MAX_BYTES {
            size.max(256).next_power_of_two()
        } else {
            size
        };
        let cached = self
            .lifetime
            .buffer_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .acquire(kind, capacity);
        let mut buffer = if let Some(buffer) = cached {
            buffer
        } else {
            let device = &self.logical.device;
            let props = &self.adapter.memory;
            match kind {
                Kind::Device | Kind::Snapshot => {
                    let create = if kind == Kind::Snapshot {
                        Buffer::snapshot
                    } else {
                        Buffer::device_local
                    };
                    create(
                        device,
                        props,
                        capacity,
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
                            },
                    )?
                }
                Kind::Transfer => Buffer::device_local(
                    device,
                    props,
                    capacity,
                    vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
                )?,
                Kind::Upload => Buffer::upload_staging(device, props, capacity)?,
                Kind::Readback => Buffer::readback(device, props, capacity)?,
                Kind::DescriptorHeap => {
                    if self.logical.native_graphics.is_none() {
                        return Err(Error::Unsupported);
                    }
                    Buffer::snapshot(
                        device,
                        props,
                        capacity,
                        super::super::descriptor_heap::BUFFER_USAGE
                            | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                            | vk::BufferUsageFlags::UNIFORM_BUFFER
                            | vk::BufferUsageFlags::STORAGE_BUFFER,
                    )?
                }
            }
        };
        buffer.size = size;
        Ok(buffer)
    }

    pub(super) fn defer_buffer_recycle(&mut self, kind: Kind, buffer: Buffer) {
        let lifetime = self.lifetime.clone();
        self.defer_release(move |_| lifetime.recycle_buffer(kind, buffer));
    }
}
