//! Direct-coherent guest pool imports via `/dev/udmabuf` + `VK_EXT_external_memory_dma_buf`.
//!
//! Exports `F_SEAL_SHRINK`-sealed `Shared` (`memfd`) slices as Linux `dma_buf` fds and
//! imports them directly into Vulkan via `VkImportMemoryFdInfoKHR` (`DMA_BUF_BIT_EXT`).
//! Bounds live imported BOs strictly (`<= MAX_HOST_IMPORT_BOS`) by importing large pools
//! (`>= 4 MiB`) directly and coalescing smaller pools into aligned 16 MiB committed slabs.
use super::{Buffer, GuestOrigin, Memory, Pool};
use crate::{Device, Error, context::Context};
use ash::vk;
use native_vk::graphics::HostImportedMemory;
use std::{
    any::Any,
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

/// Coarse committed-arena slab size for coalescing CPU-accessible pools into shared DMA-BUF BOs.
/// `memory::HostMap::host_import_lease` only spans contiguous committed `ST_RW` pages, so
/// uncommitted sparse holes are never pinned into GTT.
pub const SLAB_SIZE: u64 = 64 << 20;
/// Pools at or above this size get their own exact DMA-BUF BO unless already covered.
pub const LARGE_POOL_THRESHOLD: u64 = SLAB_SIZE;
/// Hard ceiling on live imported DMA-BUF BOs to bound AMDGPU resident BO count and
/// RADV `ws->global_bo_list` submission validation overhead without forcing shadow pools.
pub const MAX_HOST_IMPORT_BOS: usize = 512;
/// Reserve the upper half of `MAX_HOST_IMPORT_BOS` (`guard.len() >= SMALL_BO_CAP`)
/// for slabs/pools `>= MIN_RESERVED_SLAB_BYTES` so tiny uncoalesced islands never
/// starve large pools onto shadowed fallback.
pub const SMALL_BO_CAP: usize = MAX_HOST_IMPORT_BOS / 2;
const MIN_RESERVED_SLAB_BYTES: u64 = 1 << 20;

fn disabled_by_env() -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    *DISABLED.get_or_init(|| std::env::var_os("ZELDA_DISABLE_HOST_IMPORT").is_some())
}

static LIVE_BOS: AtomicUsize = AtomicUsize::new(0);
static PEAK_BOS: AtomicUsize = AtomicUsize::new(0);
static CAP_WARNED: AtomicBool = AtomicBool::new(false);
static SMALL_CAP_WARNED: AtomicBool = AtomicBool::new(false);
static DECLINE_WARNED: AtomicBool = AtomicBool::new(false);
static REGISTRY: OnceLock<Mutex<Vec<Weak<HostImportSlab>>>> = OnceLock::new();

pub(crate) fn has_live_slabs() -> bool {
    LIVE_BOS.load(Ordering::Relaxed) != 0
}

pub(super) struct HostImportSlab {
    memory: HostImportedMemory,
    canonical_start: u64,
    canonical_end: u64,
    memfd: i32,
    discard_epoch: u64,
    device_id: usize,
}

impl HostImportSlab {
    pub(super) fn flags(&self) -> vk::MemoryPropertyFlags {
        self.memory.flags
    }

    pub(super) fn memory(&self) -> &HostImportedMemory {
        &self.memory
    }
}

impl Drop for HostImportSlab {
    fn drop(&mut self) {
        LIVE_BOS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn registry() -> &'static Mutex<Vec<Weak<HostImportSlab>>> {
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

fn raw_pool_usage() -> vk::BufferUsageFlags {
    vk::BufferUsageFlags::TRANSFER_SRC
        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
        | vk::BufferUsageFlags::UNIFORM_BUFFER
        | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
        | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
        | vk::BufferUsageFlags::TRANSFER_DST
        | vk::BufferUsageFlags::STORAGE_BUFFER
        | vk::BufferUsageFlags::INDIRECT_BUFFER
        | vk::BufferUsageFlags::VERTEX_BUFFER
        | vk::BufferUsageFlags::INDEX_BUFFER
}

/// Acquire an existing live slab covering `[canonical_ptr, canonical_ptr + size)` from
/// the same `memfd` and punch-hole `discard_epoch`, or export and import a new DMA-BUF BO
/// (exact for large pools, committed slab for small pools) while enforcing `MAX_HOST_IMPORT_BOS`.
#[allow(clippy::too_many_arguments)]
fn acquire_or_import(
    ctx: &Arc<Context>,
    usage: vk::BufferUsageFlags,
    canonical_ptr: NonNull<u8>,
    size: u64,
    slab_ptr: NonNull<u8>,
    slab_size: u64,
    memfd: i32,
    file_offset: u64,
    slab_file_offset: u64,
    discard_epoch: u64,
    slab_owner: Arc<dyn Any + Send + Sync>,
) -> Result<Option<(Arc<HostImportSlab>, u64)>, Error> {
    if disabled_by_env() {
        return Ok(None);
    }
    let device_id = Arc::as_ptr(ctx) as usize;
    let pool_start = canonical_ptr.as_ptr() as u64;
    let pool_end = pool_start
        .checked_add(size)
        .ok_or(Error::Invalid("host import pool overflow"))?;
    let mut guard = registry()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut found = None;
    let mut same_memfd: Vec<(u64, u64)> = Vec::new();
    guard.retain(|weak| {
        let Some(slab) = weak.upgrade() else {
            return false;
        };
        if slab.device_id == device_id
            && slab.memfd == memfd
            && slab.discard_epoch == discard_epoch
        {
            if found.is_none()
                && slab.canonical_start <= pool_start
                && pool_end <= slab.canonical_end
            {
                found = Some(slab);
            } else {
                same_memfd.push((slab.canonical_start, slab.canonical_end));
            }
        }
        true
    });
    if let Some(slab) = found {
        let offset = pool_start - slab.canonical_start;
        return Ok(Some((slab, offset)));
    }
    let (mut import_start, mut import_file_offset, mut import_size) =
        if size >= LARGE_POOL_THRESHOLD {
            (pool_start, file_offset, size)
        } else {
            (slab_ptr.as_ptr() as u64, slab_file_offset, slab_size)
        };
    if guard.len() >= MAX_HOST_IMPORT_BOS {
        if !CAP_WARNED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "nvn.host_import: dma-buf BO cap ({MAX_HOST_IMPORT_BOS}) reached; new pools fall back to device/system allocation"
            );
        }
        return Ok(None);
    }
    let mut import_end = import_start
        .checked_add(import_size)
        .ok_or(Error::Invalid("host import slab overflow"))?;
    if pool_start < import_start || pool_end > import_end {
        return Ok(None);
    }
    // Clip the suggested arena against existing live slabs on the same memfd/epoch
    // so growing heaps never double-pin overlapping GTT ranges while still covering
    // `[pool_start, pool_end)` with page-aligned bounds.
    let align = ctx.renderer.host_import_alignment().unwrap_or(4096).max(4096);
    for &(existing_start, existing_end) in &same_memfd {
        if existing_end <= pool_start && existing_end > import_start {
            let clipped = existing_end.next_multiple_of(align).min(pool_start);
            if clipped > import_start {
                let delta = clipped - import_start;
                import_start = clipped;
                import_file_offset += delta;
            }
        }
        if existing_start >= pool_end && existing_start < import_end {
            let clipped = (existing_start & !(align - 1)).max(pool_end);
            if clipped < import_end {
                import_end = clipped;
            }
        }
    }
    import_size = import_end.saturating_sub(import_start);
    if import_size == 0 || pool_start < import_start || pool_end > import_end {
        return Ok(None);
    }
    if import_size < MIN_RESERVED_SLAB_BYTES && guard.len() >= SMALL_BO_CAP {
        if !SMALL_CAP_WARNED.swap(true, Ordering::Relaxed) {
            eprintln!(
                "nvn.host_import: small dma-buf BO cap ({SMALL_BO_CAP}/{MAX_HOST_IMPORT_BOS}) reached; reserving upper half for >= {} MiB slabs/pools",
                MIN_RESERVED_SLAB_BYTES >> 20,
            );
        }
        return Ok(None);
    }
    let import_ptr = NonNull::new(import_start as *mut u8)
        .ok_or(Error::Invalid("host import null slab pointer"))?;
    let memory = match unsafe {
        ctx.renderer.import_host_memory(
            memfd,
            import_file_offset,
            import_ptr,
            import_size,
            usage,
            slab_owner,
        )
    } {
        Ok(memory) => memory,
        Err(result) => {
            if !DECLINE_WARNED.swap(true, Ordering::Relaxed) || size >= LARGE_POOL_THRESHOLD {
                eprintln!(
                    "nvn.host_import: import_host_memory declined ({result:?}) pool_bytes={size} bo_bytes={import_size} file_offset={import_file_offset:#x}; falling back to device/system allocation"
                );
            }
            return Ok(None);
        }
    };
    let memory_type = memory.memory_type;
    let slab = Arc::new(HostImportSlab {
        memory,
        canonical_start: import_start,
        canonical_end: import_end,
        memfd,
        discard_epoch,
        device_id,
    });
    guard.push(Arc::downgrade(&slab));
    let live = LIVE_BOS.fetch_add(1, Ordering::Relaxed) + 1;
    let prev_peak = PEAK_BOS.fetch_max(live, Ordering::Relaxed);
    if size >= LARGE_POOL_THRESHOLD || live <= 4 || (live > prev_peak && live % 8 == 0) {
        eprintln!(
            "nvn.host_import: placement=dmabuf-import pool_bytes={size} bo_bytes={import_size} file_offset={import_file_offset:#x} memory_type={memory_type} live_dmabuf_bos={live}/{MAX_HOST_IMPORT_BOS}"
        );
    }
    let offset = pool_start - import_start;
    Ok(Some((slab, offset)))
}

impl Buffer {
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn host_imported(
        ctx: &Arc<Context>,
        canonical_ptr: NonNull<u8>,
        size: u64,
        slab_ptr: NonNull<u8>,
        slab_size: u64,
        memfd: i32,
        file_offset: u64,
        slab_file_offset: u64,
        discard_epoch: u64,
        slab_owner: Arc<dyn Any + Send + Sync>,
        pool_pin: Arc<dyn Any + Send + Sync>,
    ) -> Result<Option<Arc<Self>>, Error> {
        if size == 0 {
            return Err(Error::Invalid("empty allocation"));
        }
        let usage = raw_pool_usage();
        let Some((slab, memory_offset)) = acquire_or_import(
            ctx,
            usage,
            canonical_ptr,
            size,
            slab_ptr,
            slab_size,
            memfd,
            file_offset,
            slab_file_offset,
            discard_epoch,
            slab_owner,
        )?
        else {
            return Ok(None);
        };
        let handle = match ctx
            .renderer
            .bind_host_buffer(slab.memory(), memory_offset, size, usage)
        {
            Ok(handle) => handle,
            Err(result) => {
                if !DECLINE_WARNED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "nvn.host_import: bind_host_buffer declined ({result:?}) offset={memory_offset} bytes={size}; falling back"
                    );
                }
                return Ok(None);
            }
        };
        let address = unsafe {
            ctx.vk
                .get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(handle))
        };
        if address == 0 || address & 0xFFF != 0 {
            unsafe { ctx.vk.destroy_buffer(handle, None) };
            return Ok(None);
        }
        let memory = Memory::host_imported(ctx, slab, pool_pin, canonical_ptr, size);
        let buffer = Arc::new(Self {
            plans: Default::default(),
            guest_origin: Default::default(),
            ctx: ctx.clone(),
            handle,
            memory,
            size,
            address,
            conditional: false,
            host: true,
            raw_host: Some(canonical_ptr.as_ptr() as usize),
            arena: Default::default(),
            publication: Default::default(),
        });
        buffer
            .guest_origin
            .get_or_init(|| Arc::new(GuestOrigin::new(buffer.address, buffer.size)));
        Ok(Some(buffer))
    }
}

impl Device {
    /// Minimum alignment required for direct-coherent DMA-BUF guest pool imports, or `None`.
    pub fn host_import_alignment(&self) -> Option<u64> {
        self.context().renderer.host_import_alignment()
    }

    /// Preferred slab coalescing size for small CPU-accessible direct-coherent pools.
    pub fn host_import_slab_size(&self) -> u64 {
        SLAB_SIZE
    }

    /// Create a direct-coherent pool backed by `shared.canonical` (`memfd` via `/dev/udmabuf`
    /// and `VK_EXT_external_memory_dma_buf`). Returns `Ok(None)` when the BO cap or driver
    /// qualification declines import.
    #[track_caller]
    #[allow(clippy::too_many_arguments)]
    pub fn pool_host_imported(
        &self,
        canonical_ptr: NonNull<u8>,
        size: u64,
        slab_ptr: NonNull<u8>,
        slab_size: u64,
        memfd: i32,
        file_offset: u64,
        slab_file_offset: u64,
        discard_epoch: u64,
        slab_owner: Arc<dyn Any + Send + Sync>,
        pool_pin: Arc<dyn Any + Send + Sync>,
    ) -> Result<Option<Pool>, Error> {
        Ok(Buffer::host_imported(
            self.context(),
            canonical_ptr,
            size,
            slab_ptr,
            slab_size,
            memfd,
            file_offset,
            slab_file_offset,
            discard_epoch,
            slab_owner,
            pool_pin,
        )?
        .map(Pool))
    }
}
