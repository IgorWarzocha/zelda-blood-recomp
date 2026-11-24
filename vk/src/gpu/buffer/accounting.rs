//! Actual allocator ownership, including pooled and deferred buffers.
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy)]
#[repr(usize)]
pub(in crate::gpu) enum Role {
    Device,
    Snapshot,
    DescriptorHeap,
    Upload,
    Readback,
    Transfer,
    Sparse,
    Imported,
}
const NAMES: [&str; 8] = [
    "device",
    "snapshot",
    "descriptor-heap",
    "upload",
    "readback",
    "transfer",
    "sparse",
    "imported-host",
];
static BYTES: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static BUFFERS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static BLOCKS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static PRIVATE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

pub(in crate::gpu) struct Allocation {
    role: Role,
    bytes: u64,
    blocks: u64,
    buffer: bool,
}
impl Allocation {
    pub(in crate::gpu) fn new(role: Role, bytes: u64) -> Self {
        BUFFERS[role as usize].fetch_add(1, Ordering::Relaxed);
        let mut allocation = Self {
            role,
            bytes: 0,
            blocks: 0,
            buffer: true,
        };
        allocation.resize(bytes, u64::from(bytes != 0));
        allocation
    }

    /// A moved-from shell. `release` does not change the role counters.
    pub(in crate::gpu) fn inert() -> Self {
        Self {
            role: Role::Sparse,
            bytes: 0,
            blocks: 0,
            buffer: false,
        }
    }

    pub(in crate::gpu) fn mapped_page(role: Role, bytes: u64) -> Self {
        let mut allocation = Self {
            role,
            bytes: 0,
            blocks: 0,
            buffer: false,
        };
        allocation.resize(bytes, 1);
        allocation
    }

    pub(in crate::gpu) fn resize(&mut self, bytes: u64, blocks: u64) {
        let role = self.role as usize;
        if blocks >= self.blocks {
            BLOCKS[role].fetch_add(blocks - self.blocks, Ordering::Relaxed);
        } else {
            BLOCKS[role].fetch_sub(self.blocks - blocks, Ordering::Relaxed);
        }
        if bytes >= self.bytes {
            let added = bytes - self.bytes;
            BYTES[role].fetch_add(added, Ordering::Relaxed);
            if !matches!(self.role, Role::Imported) {
                let live = PRIVATE.fetch_add(added, Ordering::Relaxed) + added;
                let old = PEAK.fetch_max(live, Ordering::Relaxed);
                if live / (256 * 1024 * 1024) > old / (256 * 1024 * 1024)
                    && std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").is_some_and(|value| value == "1")
                {
                    report("retained-buffer-high-water");
                }
            }
        } else {
            BYTES[role].fetch_sub(self.bytes - bytes, Ordering::Relaxed);
            if !matches!(self.role, Role::Imported) {
                PRIVATE.fetch_sub(self.bytes - bytes, Ordering::Relaxed);
            }
        }
        self.bytes = bytes;
        self.blocks = blocks;
    }

    /// Move the physical byte charge to the owner that will free the memory.
    /// This allocation keeps the buffer count and no longer charges bytes.
    /// The counters do not change until the returned allocation is released.
    pub(in crate::gpu) fn detach_physical(&mut self) -> Self {
        let detached = Self {
            role: self.role,
            bytes: self.bytes,
            blocks: self.blocks,
            buffer: false,
        };
        self.bytes = 0;
        self.blocks = 0;
        detached
    }

    // Explicit release after VkMemory is actually freed, not ordinary Rust
    // Drop: a failed-idle leak is still physically retained device ownership.
    pub(in crate::gpu) fn release(&mut self) {
        self.resize(0, 0);
        if self.buffer {
            BUFFERS[self.role as usize].fetch_sub(1, Ordering::Relaxed);
        }
    }
}

pub(in crate::gpu) fn role(usage: vk::BufferUsageFlags, flags: vk::MemoryPropertyFlags) -> Role {
    if usage.contains(super::super::descriptor_heap::BUFFER_USAGE) {
        Role::DescriptorHeap
    } else if flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE) {
        if flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) {
            Role::Snapshot
        } else if usage == vk::BufferUsageFlags::TRANSFER_DST {
            Role::Readback
        } else {
            Role::Upload
        }
    } else if usage == (vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST) {
        Role::Transfer
    } else {
        Role::Device
    }
}

pub(in crate::gpu) fn report(reason: &str) {
    let roles: Vec<_> = NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(
                "{name}:bytes={},buffers={},memory_blocks={}",
                BYTES[i].load(Ordering::Relaxed),
                BUFFERS[i].load(Ordering::Relaxed),
                BLOCKS[i].load(Ordering::Relaxed)
            )
        })
        .collect();
    eprintln!(
        "vk buffer allocation roles: reason={reason} retained_private_bytes={} peak_private_bytes={} {}; process-wide VkBuffer allocations include pool/deferred owners until actual free; imported host binding separate, excludes images and driver allocations",
        PRIVATE.load(Ordering::Relaxed),
        PEAK.load(Ordering::Relaxed),
        roles.join(" ")
    );
}
