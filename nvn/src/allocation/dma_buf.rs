//! Dedicated read-only BDA allocations backed by an original sealed payload.
use super::{Buffer, Memory, Span};
use crate::{Error, PhysicalSlice, Preparation, context::Context};
use ash::vk;
use native_vk::graphics::{SealedStorage, StorageExporter};
use std::{
    os::fd::{AsRawFd, IntoRawFd},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

static COMMITTED: AtomicU64 = AtomicU64::new(0);

pub(super) struct Credit(u64);
impl Credit {
    fn reserve(bytes: u64) -> Option<Self> {
        let charge = bytes.max(64 * 1024);
        Self::claim(charge)?;
        Some(Self(charge))
    }

    fn grow(&mut self, bytes: u64) -> Option<()> {
        // Both pages and dedicated Vulkan allocations consume a bounded pilot
        // budget. Charge a minimum even to the smallest payload.
        let charge = bytes.max(64 * 1024).max(self.0);
        let extra = charge - self.0;
        if extra == 0 {
            return Some(());
        }
        Self::claim(extra)?;
        self.0 = charge;
        Some(())
    }

    fn claim(bytes: u64) -> Option<()> {
        COMMITTED
            .try_update(Relaxed, Relaxed, |old| {
                old.checked_add(bytes).filter(|&total| total <= 16 << 20)
            })
            .ok()?;
        Some(())
    }
}
impl Drop for Credit {
    fn drop(&mut self) {
        COMMITTED.fetch_sub(self.0, Relaxed);
    }
}

impl Preparation {
    pub fn imports_readonly_storage(&self) -> bool {
        self.context()
            .renderer
            .graphics_storage_dma_buf()
            .is_some_and(|cap| cap.importable())
    }

    /// Produce once into the exact pages the device will read. The fresh
    /// allocation grants no authority over any guest mapping or resident pool.
    #[track_caller]
    pub fn import_readonly_storage(
        &self,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<PhysicalSlice, Error> {
        let ctx = self.context();
        let cap = ctx
            .renderer
            .graphics_storage_dma_buf()
            .filter(|cap| cap.importable())
            .ok_or(Error::NoDevice("read-only storage DMA-BUF not enabled"))?;
        let size = SealedStorage::padded_len(len as u64)
            .ok_or(Error::Invalid("DMA-BUF storage extent"))?;
        // Decline immutable exporter failure and full live capacity before
        // creating/destroying a Vulkan handle. Final requirements may grow
        // this same physical credit; every failure releases it through RAII.
        let exporter = SealedStorage::exporter()
            .map_err(|error| Error::Resource(format!("DMA-BUF open_udmabuf: {error}")))?;
        let credit = Credit::reserve(size).ok_or(Error::NoDevice("DMA-BUF pilot live budget"))?;
        let mut external =
            vk::ExternalMemoryBufferCreateInfo::default().handle_types(cap.handle_type);
        let create = vk::BufferCreateInfo::default()
            .flags(cap.create_flags)
            .usage(cap.usage)
            .size(size)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut external);
        let handle = unsafe { ctx.vk.create_buffer(&create, None) }?;
        let site = std::panic::Location::caller();
        let result = bind(ctx, handle, size, len, cap, exporter, credit, fill, site);
        let (memory, address) = match result {
            Ok(result) => result,
            Err(error) => {
                unsafe { ctx.vk.destroy_buffer(handle, None) };
                return Err(error);
            }
        };
        let buffer = Arc::new(Buffer {
            plans: Default::default(),
            guest_origin: Default::default(),
            ctx: ctx.clone(),
            handle,
            memory,
            size,
            pool_size: size,
            address,
            base_offset: 0,
            conditional: false,
            host: false,
            raw_host: None,
            arena: Default::default(),
            publication: Default::default(),
        });
        if address == 0 {
            return Err(Error::Invalid(
                "DMA-BUF storage has no buffer device address",
            ));
        }
        Ok(PhysicalSlice::private(
            Span {
                buffer,
                offset: 0,
                len: len as u64,
            },
            false,
        ))
    }
}

fn bind(
    ctx: &Context,
    handle: vk::Buffer,
    size: u64,
    len: usize,
    cap: &native_vk::graphics::GraphicsStorageImport,
    exporter: StorageExporter,
    mut credit: Credit,
    fill: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    site: &'static std::panic::Location<'static>,
) -> Result<(Memory, u64), Error> {
    let mut dedicated = vk::MemoryDedicatedRequirements::default();
    let mut out = vk::MemoryRequirements2::default().push_next(&mut dedicated);
    unsafe {
        ctx.vk.get_buffer_memory_requirements2(
            &vk::BufferMemoryRequirementsInfo2::default().buffer(handle),
            &mut out,
        )
    };
    let requirements = out.memory_requirements;
    let dedicated = cap.dedicated_only()
        || dedicated.requires_dedicated_allocation != 0
        || dedicated.prefers_dedicated_allocation != 0;
    let pages = SealedStorage::padded_len(requirements.size.max(size))
        .ok_or(Error::Invalid("DMA-BUF memory extent"))?;
    if dedicated && pages != requirements.size {
        return Err(Error::Invalid(
            "DMA-BUF dedicated extent differs from binding requirements",
        ));
    }
    credit
        .grow(pages)
        .ok_or(Error::NoDevice("DMA-BUF pilot live budget"))?;
    let (fd, bytes) = exporter
        .create(
            pages,
            len,
            |step, error| Error::Resource(format!("DMA-BUF {step}: {error}")),
            fill,
        )?
        .into_parts();
    let extension = ash::khr::external_memory_fd::Device::new(&ctx.instance, &ctx.vk);
    let mut actual = vk::MemoryFdPropertiesKHR::default();
    unsafe { extension.get_memory_fd_properties(cap.handle_type, fd.as_raw_fd(), &mut actual) }?;
    let mut compatible = requirements;
    compatible.memory_type_bits &= actual.memory_type_bits;
    let memory_type = super::system_buffer_type(ctx, compatible).ok_or(Error::NoDevice(
        "DMA-BUF fd lacks a compatible coherent system memory type",
    ))?;
    let ty = ctx.heaps.memory_types[memory_type as usize];
    let mut flags =
        vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
    let mut fd_info = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(cap.handle_type)
        .fd(fd.as_raw_fd());
    let mut one = vk::MemoryDedicatedAllocateInfo::default().buffer(handle);
    let mut allocate = vk::MemoryAllocateInfo::default()
        .allocation_size(bytes)
        .memory_type_index(memory_type)
        .push_next(&mut flags)
        .push_next(&mut fd_info);
    if dedicated {
        allocate = allocate.push_next(&mut one);
    }
    // vk-mem 0.5 cannot attach this allocation's ImportMemoryFdInfoKHR.
    let raw = unsafe { ctx.vk.allocate_memory(&allocate, None) }?;
    // Vulkan takes ownership only on successful import.
    let _ = fd.into_raw_fd();
    // Vulkan destruction must retire the resource before its bound memory.
    if let Err(error) = unsafe { ctx.vk.bind_buffer_memory(handle, raw, 0) } {
        unsafe { ctx.vk.free_memory(raw, None) };
        return Err(error.into());
    }
    let address = unsafe {
        ctx.vk
            .get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(handle))
    };
    let memory = Memory::imported(ctx, raw, bytes, memory_type, site, Some(credit));
    platform::frame_trace::event(
        "nvn_dma_buf_storage_import",
        format_args!(
            "owner={} buffer={handle:?} memory={raw:?} address={address:#x} bytes={len} allocation_bytes={bytes} fd_bits={:#x} compatible_bits={:#x} memory_type={memory_type} heap={} flags={:#x} dedicated={dedicated}",
            ctx.renderer.trace_owner(),
            actual.memory_type_bits,
            compatible.memory_type_bits,
            ty.heap_index,
            ty.property_flags.as_raw()
        ),
    );
    Ok((memory, address))
}
