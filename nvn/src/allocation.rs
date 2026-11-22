use super::{Error, context::Context};
use ash::vk;
use std::sync::Arc;
mod audit;
mod guest;
pub(crate) use guest::GuestOrigin;
pub use guest::GuestRegistration;
mod memory;
mod placement;
pub(crate) use memory::allocate;
use memory::{allocate_type, memory_type, system_buffer_type};
pub(crate) struct Memory {
    pub(crate) bytes: u64,
    pub raw: vk::DeviceMemory,
    host_cached: bool,
    _charge: Option<audit::Charge>,
}

#[derive(Clone)]
pub struct Pool(pub(crate) Arc<Buffer>);
impl Pool {
    pub fn raw_reads_prefer_dma(&self) -> bool {
        !self.0.memory.host_cached
    }

    pub fn has_raw_host_mapping(&self) -> bool {
        self.0.raw_host.is_some()
    }
}
impl Pool {
    pub fn size(&self) -> u64 {
        self.0.size
    }
}

pub(crate) struct Buffer {
    pub(crate) plans: crate::execute::plan::lifetime::Links,
    pub(crate) guest_origin: std::sync::OnceLock<Arc<GuestOrigin>>,
    pub ctx: Arc<Context>,
    pub handle: vk::Buffer,
    pub(crate) memory: Memory,
    pub size: u64,
    pub address: u64,
    host: bool,
    pub(crate) raw_host: Option<usize>,
    pub(crate) arena: std::sync::OnceLock<crate::upload_arena::Mapped>,
}

#[derive(Clone, Copy, PartialEq)]
enum Placement {
    Device,
    Mapped(vk::MemoryPropertyFlags),
    RawArena(bool),
    CpuVisibleLocal,
    AstcBlocks,
    Predicate,
}

impl Buffer {
    pub(crate) fn predicate(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        Self::create(ctx, 4, Placement::Predicate)
    }

    #[track_caller]
    pub fn new(ctx: &Arc<Context>, size: u64, host: bool) -> Result<Arc<Self>, Error> {
        let placement = if host {
            Placement::Mapped(vk::MemoryPropertyFlags::empty())
        } else {
            Placement::Device
        };
        Self::create(ctx, size, placement)
    }

    #[track_caller]
    pub(crate) fn pool(
        ctx: &Arc<Context>,
        size: u64,
        cpu_visible: bool,
    ) -> Result<Arc<Self>, Error> {
        // Large raw pools compete with native images for the device budget.
        // Allocation size selects budget admission, not forced PCIe residency.
        let placement = if size >= 16 << 20 {
            Placement::RawArena(cpu_visible)
        } else if cpu_visible {
            Placement::CpuVisibleLocal
        } else {
            Placement::Device
        };
        let buffer = Self::create(ctx, size, placement)?;
        buffer
            .guest_origin
            .get_or_init(|| Arc::new(GuestOrigin::new(buffer.address, buffer.size)));
        Ok(buffer)
    }

    #[track_caller]
    pub(crate) fn astc_blocks(ctx: &Arc<Context>, size: u64) -> Result<Arc<Self>, Error> {
        Self::create(ctx, size, Placement::AstcBlocks)
    }

    #[track_caller]
    pub(crate) fn readback(ctx: &Arc<Context>, size: u64) -> Result<Arc<Self>, Error> {
        Self::create(
            ctx,
            size,
            Placement::Mapped(vk::MemoryPropertyFlags::HOST_CACHED),
        )
    }

    #[track_caller]
    pub(crate) fn shader_data(ctx: &Arc<Context>, size: u64) -> Result<Arc<Self>, Error> {
        Self::create(
            ctx,
            size,
            Placement::Mapped(vk::MemoryPropertyFlags::DEVICE_LOCAL),
        )
    }

    #[track_caller]
    fn create(ctx: &Arc<Context>, size: u64, placement: Placement) -> Result<Arc<Self>, Error> {
        if size == 0 {
            return Err(Error::Invalid("empty allocation"));
        }
        let mut usage = vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
            | vk::BufferUsageFlags::UNIFORM_BUFFER
            | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
            | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
            | vk::BufferUsageFlags::TRANSFER_DST
            | vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::INDIRECT_BUFFER
            | vk::BufferUsageFlags::VERTEX_BUFFER
            | vk::BufferUsageFlags::INDEX_BUFFER;
        if placement == Placement::Predicate {
            usage |= vk::BufferUsageFlags::CONDITIONAL_RENDERING_EXT;
        }
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let handle = unsafe { ctx.vk.create_buffer(&info, None) }?;
        let site = std::panic::Location::caller();
        let allocate = || {
            let r = unsafe { ctx.vk.get_buffer_memory_requirements(handle) };
            let required = if matches!(placement, Placement::Mapped(_)) {
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
            } else {
                vk::MemoryPropertyFlags::DEVICE_LOCAL
            };
            let mut host = matches!(placement, Placement::Mapped(_));
            let mut raw_mappable = false;
            let mem = if placement == Placement::CpuVisibleLocal {
                let coherent =
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
                let local = memory_type(ctx, r, required | coherent);
                static REPORT: std::sync::Once = std::sync::Once::new();
                REPORT.call_once(|| eprintln!("nvn: CPU-accessible local pool mapping type={local:?} (None requires staged publication)"));
                if let Some(index) = local {
                    raw_mappable = true;
                    allocate_type(ctx, r.size, index, true, site)?
                } else {
                    allocate(ctx, r, required, true, site)?
                }
            } else if let Placement::RawArena(cpu_visible) = placement {
                let (memory, mappable) = placement::raw_pool(ctx, r, cpu_visible, site)?;
                raw_mappable = mappable;
                memory
            } else if placement == Placement::AstcBlocks {
                // Compressed archival blocks are separate from the frequently
                // sampled decoded image and remain an upload source.
                let system = system_buffer_type(ctx, r);
                use std::sync::atomic::{AtomicU64, Ordering};
                static SEEN: AtomicU64 = AtomicU64::new(0);
                let flag = 1 << system.unwrap_or(32);
                if SEEN.fetch_or(flag, Ordering::Relaxed) & flag == 0 {
                    if let Some(i) = system {
                        eprintln!(
                            "nvn: exact ASTC blocks in nonlocal memory type={i} heap={}",
                            ctx.heaps.memory_types[i as usize].heap_index
                        );
                    } else {
                        eprintln!(
                            "nvn: no compatible nonlocal ASTC block memory; using guarded device-local backing"
                        );
                    }
                }
                host = system.is_some();
                if let Some(i) = system {
                    allocate_type(ctx, r.size, i, true, site)?
                } else {
                    allocate(ctx, r, required, true, site)?
                }
            } else if let Placement::Mapped(preferred) = placement
                && !preferred.is_empty()
            {
                let index = memory_type(ctx, r, required | preferred)
                    .or_else(|| memory_type(ctx, r, required))
                    .ok_or(Error::NoDevice("no coherent host heap"))?;
                let selected = ctx.heaps.memory_types[index as usize];
                static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                static READBACK: std::sync::atomic::AtomicU32 =
                    std::sync::atomic::AtomicU32::new(0);
                let seen = if preferred == vk::MemoryPropertyFlags::HOST_CACHED {
                    &READBACK
                } else {
                    &SEEN
                };
                if seen.fetch_or(1 << index, std::sync::atomic::Ordering::Relaxed) & (1 << index)
                    == 0
                {
                    eprintln!(
                        "nvn: mapped buffer preferred={preferred:?} memory type={index} heap={} preferred_met={} flags={:?}",
                        selected.heap_index,
                        selected.property_flags.contains(preferred),
                        selected.property_flags
                    );
                }
                allocate_type(ctx, r.size, index, true, site)?
            } else {
                allocate(ctx, r, required, true, site)?
            };
            if let Err(e) = unsafe { ctx.vk.bind_buffer_memory(handle, mem.raw, 0) } {
                unsafe { ctx.vk.free_memory(mem.raw, None) };
                return Err(e.into());
            }
            let raw_host = if raw_mappable {
                match unsafe {
                    ctx.vk
                        .map_memory(mem.raw, 0, size, vk::MemoryMapFlags::empty())
                } {
                    Ok(ptr) => Some(ptr as usize),
                    Err(error) => {
                        eprintln!(
                            "nvn: coherent raw pool mapping unavailable; readback remains required: {error:?}"
                        );
                        None
                    }
                }
            } else {
                None
            };
            Ok((mem, host, raw_host))
        };
        match allocate() {
            Ok((memory, host, raw_host)) => Ok(Arc::new(Self {
                plans: Default::default(),
                guest_origin: Default::default(),
                ctx: ctx.clone(),
                handle,
                memory,
                size,
                address: unsafe {
                    ctx.vk.get_buffer_device_address(
                        &vk::BufferDeviceAddressInfo::default().buffer(handle),
                    )
                },
                host,
                raw_host,
                arena: Default::default(),
            })),
            Err(e) => {
                unsafe { ctx.vk.destroy_buffer(handle, None) };
                Err(e)
            }
        }
    }
    // Called only on private, coherent staging before first submission.
    pub(super) fn upload(ctx: &Arc<Context>, bytes: &[u8]) -> Result<Arc<Self>, Error> {
        let buffer = Self::shader_data(ctx, bytes.len() as u64)?;
        Self::initialize(buffer, &[(0, bytes)])
    }
    pub(super) fn upload_chunks(
        ctx: &Arc<Context>,
        size: u64,
        chunks: &[(u64, &[u8])],
    ) -> Result<Arc<Self>, Error> {
        Self::initialize(Self::new(ctx, size, true)?, chunks)
    }

    fn initialize(buffer: Arc<Self>, chunks: &[(u64, &[u8])]) -> Result<Arc<Self>, Error> {
        Self::seed_private(&buffer, chunks)?;
        Ok(buffer)
    }

    /// Seed an untouched private allocation. A retained GPU span must never
    /// observe the host replacing its bytes outside the device command order.
    pub(crate) fn seed_new(buffer: &mut Arc<Self>, chunks: &[(u64, &[u8])]) -> Result<bool, Error> {
        let b = Arc::get_mut(buffer).ok_or(Error::Invalid("initializing a shared buffer"))?;
        if !b.host {
            return Ok(false);
        }
        Self::seed_private(b, chunks)?;
        Ok(true)
    }

    fn seed_private(buffer: &Self, chunks: &[(u64, &[u8])]) -> Result<(), Error> {
        let ctx = &buffer.ctx;
        unsafe {
            let dest = ctx.vk.map_memory(
                buffer.memory.raw,
                0,
                buffer.size,
                vk::MemoryMapFlags::empty(),
            )?;
            for &(offset, bytes) in chunks {
                assert!(offset <= buffer.size && bytes.len() as u64 <= buffer.size - offset);
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    dest.cast::<u8>().add(offset as usize),
                    bytes.len(),
                );
            }
            ctx.vk.unmap_memory(buffer.memory.raw);
        }
        Ok(())
    }
    // Mapping coherent storage does not prove that its bytes are ready.
    // The readback owner controls visibility and exclusive reuse separately.
    pub(super) fn map_readback(&self) -> Result<std::ptr::NonNull<u8>, Error> {
        if !self.host {
            return Err(Error::Invalid("unmappable readback"));
        }
        if self.size > isize::MAX as u64 {
            return Err(Error::Invalid("readback size"));
        }
        let source = unsafe {
            self.ctx
                .vk
                .map_memory(self.memory.raw, 0, self.size, vk::MemoryMapFlags::empty())?
        };
        Ok(std::ptr::NonNull::new(source.cast()).expect("successful memory mapping"))
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            if self.arena.get().is_some() || self.raw_host.is_some() {
                self.ctx.vk.unmap_memory(self.memory.raw);
            }
            self.ctx.vk.destroy_buffer(self.handle, None);
            self.ctx.vk.free_memory(self.memory.raw, None);
        }
    }
}

#[derive(Clone)]
pub(crate) struct Span {
    pub buffer: Arc<Buffer>,
    pub offset: u64,
    pub len: u64,
}
impl Span {
    pub fn slice(&self, offset: u64, len: u64) -> Self {
        debug_assert!(offset < self.len && len <= self.len - offset);
        Self {
            buffer: self.buffer.clone(),
            offset: self.offset + offset,
            len,
        }
    }
    pub fn overlaps(&self, r: &Self) -> bool {
        self.buffer.handle == r.buffer.handle
            && self.offset < r.offset + r.len
            && r.offset < self.offset + self.len
    }
}
