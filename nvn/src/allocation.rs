use super::{Error, context::Context};
use ash::vk;
use std::sync::Arc;
mod guest;
pub(crate) use guest::GuestOrigin;
pub use guest::{CpuPool, GuestRegistration};
#[cfg(target_os = "linux")]
pub(crate) mod dma_buf;
pub(crate) mod host_import;
mod memory;
mod placement {
    //! GPU-consumed raw pools prefer local bandwidth while preserving image headroom.
    use super::{
        Memory,
        memory::{create_aligned_buffer_type, memory_type, system_buffer_type},
    };
    use crate::{Error, context::Context};
    use ash::vk;
    use std::sync::Arc;

    pub(super) fn raw_pool(
        ctx: &Arc<Context>,
        info: &vk::BufferCreateInfo<'_>,
        requirements: vk::MemoryRequirements,
        cpu_visible: bool,
        site: &'static std::panic::Location<'static>,
    ) -> Result<(vk::Buffer, Memory, bool), Error> {
        use vk::MemoryPropertyFlags as M;
        let coherent = M::HOST_VISIBLE | M::HOST_COHERENT;
        let local = cpu_visible
            .then(|| memory_type(ctx, requirements, M::DEVICE_LOCAL | coherent))
            .flatten()
            .or_else(|| memory_type(ctx, requirements, M::DEVICE_LOCAL));
        let system = system_buffer_type(ctx, requirements);
        let budget = ctx.renderer.device_memory_budget();
        // The driver budget includes current images, pools and driver storage.
        // A pool of 4 MiB or more keeps a fifth free, the same reserve as the
        // shared-desktop headroom guard. A smaller pool keeps a thirty-second.
        // Placement is permanent: a pool that misses device memory stays in
        // system memory, and the GPU reads every byte of it across the bus.
        // An unavailable budget retains the coherent system-memory fallback.
        let reserve = if requirements.size < 4 << 20 { 32 } else { 5 };
        let fits = budget.is_some_and(|[used, limit]| {
            used.saturating_add(requirements.size) < limit.saturating_sub(limit / reserve)
        });
        if let Some(index) = local
            && (fits || system.is_none())
        {
            match create_aligned_buffer_type(ctx, info, index, false, 4096, site) {
                Ok((handle, memory)) => {
                    let flags = ctx.heaps.memory_types[index as usize].property_flags;
                    let mapped = cpu_visible && flags.contains(coherent);
                    eprintln!(
                        "nvn.raw_pool placement=device-local bytes={} memory_type={index} cpu_mapping={mapped} budget={budget:?}",
                        requirements.size,
                    );
                    return Ok((handle, memory, mapped));
                }
                Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)) if system.is_some() => {
                    eprintln!(
                        "nvn.raw_pool local_allocation_failed bytes={} memory_type={index}; using coherent system memory",
                        requirements.size,
                    );
                }
                Err(error) => return Err(error),
            }
        }
        let index = system.ok_or(Error::NoDevice("no compatible raw pool memory"))?;
        let (handle, memory) = create_aligned_buffer_type(ctx, info, index, false, 4096, site)?;
        eprintln!(
            "nvn.raw_pool placement=system bytes={} memory_type={index} budget={budget:?}; device budget or capability fallback",
            requirements.size,
        );
        Ok((handle, memory, true))
    }
}
pub(crate) use memory::{Memory, Request, allocate};
use memory::{
    allocate_type, buffer_requirements, create_aligned_buffer, create_aligned_buffer_type,
    memory_type, system_buffer_type, system_buffer_type_with,
};

#[derive(Clone)]
pub struct Pool(pub(crate) Arc<Buffer>);
impl Pool {
    pub fn raw_reads_prefer_dma(&self) -> bool {
        !self.0.memory.host_cached
    }

    pub fn has_raw_host_mapping(&self) -> bool {
        self.0.raw_host.is_some()
    }

    pub fn is_host_imported(&self) -> bool {
        self.0.memory.is_host_imported()
    }

    pub fn memory_properties(&self) -> vk::MemoryPropertyFlags {
        self.0.memory.flags
    }
}
impl Pool {
    pub fn address(&self) -> u64 {
        self.0.address
    }

    pub fn size(&self) -> u64 {
        self.0.size
    }

    /// Exact lease bytes, not reservation or physical residency.
    pub fn allocation_bytes(&self) -> u64 {
        self.0.memory.bytes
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
    pub(crate) conditional: bool,
    host: bool,
    pub(crate) raw_host: Option<usize>,
    pub(crate) arena: std::sync::OnceLock<crate::upload_arena::Mapped>,
    pub(crate) publication: std::sync::OnceLock<crate::publication::PhysicalCharge>,
}

#[derive(Clone, Copy, PartialEq)]
enum Placement {
    Device,
    PageTable,
    Mapped(vk::MemoryPropertyFlags),
    RawArena(bool),
    CpuVisibleLocal,
    AstcBlocks { require_system: bool },
    PackedCapture,
    Predicate,
}

impl Buffer {
    pub(crate) fn predicate(ctx: &Arc<Context>, size: u64) -> Result<Arc<Self>, Error> {
        Self::create(ctx, size, Placement::Predicate)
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
    pub(crate) fn astc_blocks(
        ctx: &Arc<Context>,
        size: u64,
        require_system: bool,
    ) -> Result<Arc<Self>, Error> {
        Self::create(ctx, size, Placement::AstcBlocks { require_system })
    }

    #[track_caller]
    pub(crate) fn packed_capture(
        ctx: &Arc<Context>,
        size: u64,
        admit: &mut dyn FnMut(u64) -> bool,
    ) -> Result<Option<Arc<Self>>, Error> {
        Self::create_admitted(ctx, size, Placement::PackedCapture, Some(admit))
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
    pub(crate) fn page_table(ctx: &Arc<Context>, size: u64) -> Result<Arc<Self>, Error> {
        Self::create(ctx, size, Placement::PageTable)
    }

    #[track_caller]
    fn create(ctx: &Arc<Context>, size: u64, placement: Placement) -> Result<Arc<Self>, Error> {
        Ok(Self::create_admitted(ctx, size, placement, None)?.expect("required buffer"))
    }

    #[track_caller]
    fn create_admitted(
        ctx: &Arc<Context>,
        size: u64,
        placement: Placement,
        admit_capture: Option<&mut dyn FnMut(u64) -> bool>,
    ) -> Result<Option<Arc<Self>>, Error> {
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
        let mut info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let families;
        if placement == Placement::PackedCapture
            && let Some(producer) = ctx.renderer.texture_compute_family()
            && producer != ctx.family
        {
            // Disjoint immutable CPU snapshots can be read independently
            // by either queue. Destination images remain exclusive.
            families = [ctx.family, producer];
            info = info
                .sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&families);
        }
        let aligned_4k = matches!(
            placement,
            Placement::Device
                | Placement::PageTable
                | Placement::RawArena(_)
                | Placement::CpuVisibleLocal
        );
        let site = std::panic::Location::caller();
        let allocated: Result<Option<(vk::Buffer, Memory, bool, Option<usize>)>, Error> =
            if aligned_4k {
                let r = buffer_requirements(ctx, &info);
                let coherent =
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
                let (handle, memory, host, raw_mappable) = match placement {
                    Placement::PageTable => {
                        let index = memory_type(
                            ctx,
                            r,
                            coherent | vk::MemoryPropertyFlags::DEVICE_LOCAL,
                        )
                        .or_else(|| memory_type(ctx, r, coherent))
                        .ok_or(Error::NoDevice("no coherent host heap for page table"))?;
                        let (handle, memory) =
                            create_aligned_buffer_type(ctx, &info, index, false, 4096, site)?;
                        (handle, memory, true, false)
                    }
                    Placement::CpuVisibleLocal => {
                        let local = memory_type(
                            ctx,
                            r,
                            vk::MemoryPropertyFlags::DEVICE_LOCAL | coherent,
                        );
                        static REPORT: std::sync::Once = std::sync::Once::new();
                        REPORT.call_once(|| eprintln!("nvn: CPU-accessible local pool mapping type={local:?} (None requires staged publication)"));
                        if let Some(index) = local {
                            let (handle, memory) =
                                create_aligned_buffer_type(ctx, &info, index, false, 4096, site)?;
                            (handle, memory, false, true)
                        } else {
                            let (handle, memory) = create_aligned_buffer(
                                ctx,
                                &info,
                                vk::MemoryPropertyFlags::DEVICE_LOCAL,
                                4096,
                                site,
                            )?;
                            (handle, memory, false, false)
                        }
                    }
                    Placement::RawArena(cpu_visible) => {
                        let (handle, memory, mappable) =
                            placement::raw_pool(ctx, &info, r, cpu_visible, site)?;
                        (handle, memory, false, mappable)
                    }
                    Placement::Device => {
                        let (handle, memory) = create_aligned_buffer(
                            ctx,
                            &info,
                            vk::MemoryPropertyFlags::DEVICE_LOCAL,
                            4096,
                            site,
                        )?;
                        (handle, memory, false, false)
                    }
                    _ => unreachable!(),
                };
                let raw_host = if raw_mappable {
                    match memory.mapped() {
                        Ok(ptr) => Some(ptr.as_ptr() as usize),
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
                Ok(Some((handle, memory, host, raw_host)))
            } else {
                let handle = unsafe { ctx.vk.create_buffer(&info, None) }?;
                let allocate_existing = || {
                    let request = Request::buffer(ctx, handle);
                    let r = request.requirements;
                    let required = if matches!(placement, Placement::Mapped(_)) {
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT
                    } else {
                        vk::MemoryPropertyFlags::DEVICE_LOCAL
                    };
                    let mut host = matches!(placement, Placement::Mapped(_));
                    let memory = if placement == Placement::PackedCapture {
                        // The authoritative fallback may read these same immutable
                        // bytes from the CPU. Don't put speculative captures in VRAM
                        // or in a coherent but CPU-uncached memory type.
                        let index =
                            system_buffer_type_with(ctx, r, vk::MemoryPropertyFlags::HOST_CACHED)
                                .ok_or(Error::NoDevice(
                                    "no cached system heap for packed texture capture",
                                ))?;
                        if !admit_capture.expect("capture budget")(r.size) {
                            return Ok(None);
                        }
                        host = true;
                        // This buffer already suballocates its own range. Bind one
                        // exact physical backing so the bank can account for its
                        // reservation and retirement without allocator idle pages.
                        allocate_type(
                            ctx,
                            Request {
                                dedicated: true,
                                ..request
                            },
                            index,
                            site,
                        )?
                    } else if let Placement::AstcBlocks { require_system } = placement {
                        // Compressed archival blocks are separate from the frequently
                        // sampled decoded image and remain an upload source.
                        let system = system_buffer_type(ctx, r);
                        if require_system && system.is_none() {
                            return Err(Error::NoDevice("no compatible nonlocal ASTC archive heap"));
                        }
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
                            allocate_type(ctx, request, i, site)?
                        } else {
                            allocate(ctx, request, required, site)?
                        }
                    } else if let Placement::Mapped(preferred) = placement
                        && !preferred.is_empty()
                    {
                        let index = memory_type(ctx, r, required | preferred)
                            .or_else(|| memory_type(ctx, r, required))
                            .ok_or(Error::NoDevice("no coherent host heap"))?;
                        let selected = ctx.heaps.memory_types[index as usize];
                        static SEEN: std::sync::atomic::AtomicU32 =
                            std::sync::atomic::AtomicU32::new(0);
                        static READBACK: std::sync::atomic::AtomicU32 =
                            std::sync::atomic::AtomicU32::new(0);
                        let seen = if preferred == vk::MemoryPropertyFlags::HOST_CACHED {
                            &READBACK
                        } else {
                            &SEEN
                        };
                        if seen.fetch_or(1 << index, std::sync::atomic::Ordering::Relaxed)
                            & (1 << index)
                            == 0
                        {
                            eprintln!(
                                "nvn: mapped buffer preferred={preferred:?} memory type={index} heap={} preferred_met={} flags={:?}",
                                selected.heap_index,
                                selected.property_flags.contains(preferred),
                                selected.property_flags
                            );
                        }
                        allocate_type(ctx, request, index, site)?
                    } else {
                        allocate(ctx, request, required, site)?
                    };
                    Ok(Some((handle, memory, host, None)))
                };
                match allocate_existing() {
                    Ok(Some(res)) => Ok(Some(res)),
                    Ok(None) => {
                        unsafe { ctx.vk.destroy_buffer(handle, None) };
                        Ok(None)
                    }
                    Err(e) => {
                        unsafe { ctx.vk.destroy_buffer(handle, None) };
                        Err(e)
                    }
                }
            };
        let Some((handle, memory, host, raw_host)) = allocated? else {
            return Ok(None);
        };
        let address = unsafe {
            ctx.vk.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(handle),
            )
        };
        if aligned_4k && address & 0xFFF != 0 {
            unsafe { ctx.vk.destroy_buffer(handle, None) };
            return Err(Error::Invalid("unaligned 4 KiB buffer device address"));
        }
        Ok(Some(Arc::new(Self {
            plans: Default::default(),
            guest_origin: Default::default(),
            ctx: ctx.clone(),
            handle,
            memory,
            size,
            address,
            conditional: placement == Placement::Predicate,
            host,
            raw_host,
            arena: Default::default(),
            publication: Default::default(),
        })))
    }
    // Called only on private, coherent staging before first submission.
    pub(super) fn upload(ctx: &Arc<Context>, bytes: &[u8]) -> Result<Arc<Self>, Error> {
        let buffer = Self::shader_data(ctx, bytes.len() as u64)?;
        Self::initialize(buffer, &[(0, bytes)])
    }
    fn initialize(buffer: Arc<Self>, chunks: &[(u64, &[u8])]) -> Result<Arc<Self>, Error> {
        Self::seed_private(&buffer, chunks)?;
        Ok(buffer)
    }

    /// Seed an untouched private allocation. A retained GPU span must never
    /// observe the host replacing its bytes outside the device command order.
    pub(crate) fn fill_new(
        buffer: &mut Arc<Self>,
        fill: impl FnOnce(&mut [std::mem::MaybeUninit<u8>]) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let b = Arc::get_mut(buffer).ok_or(Error::Invalid("initializing a shared buffer"))?;
        if !b.host {
            return Ok(false);
        }
        let size = usize::try_from(b.size)
            .ok()
            .filter(|size| *size <= isize::MAX as usize)
            .ok_or(Error::Invalid("packed initialization size"))?;
        let dest = b.memory.mapped()?;
        // This sole unpublished Buffer owns a non-overlapping memory lease.
        // The producer decides the exact initialized ranges before lending it.
        let out = unsafe { std::slice::from_raw_parts_mut(dest.as_ptr().cast(), size) };
        fill(out)?;
        Ok(true)
    }

    fn seed_private(buffer: &Self, chunks: &[(u64, &[u8])]) -> Result<(), Error> {
        let dest = buffer.memory.mapped()?;
        for &(offset, bytes) in chunks {
            assert!(offset <= buffer.size && bytes.len() as u64 <= buffer.size - offset);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    dest.as_ptr().add(offset as usize),
                    bytes.len(),
                );
            }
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
        self.memory.mapped()
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_buffer(self.handle, None);
        }
        // Memory returns its exact lease after the resource is destroyed.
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
