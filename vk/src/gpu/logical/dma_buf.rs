//! Physical compatibility for one prospective NVN read-only storage class.
//! No file, allocation, buffer or imported bytes are created by this query.
use crate::gpu::{adapter::Adapter, instance::Loaded};
use ash::vk;

#[cfg(target_os = "linux")]
pub use payload::{SealedStorage, StorageExporter};
#[cfg(target_os = "linux")]
mod payload;

#[derive(Clone, Copy, Debug)]
pub struct GraphicsStorageImport {
    pub create_flags: vk::BufferCreateFlags,
    pub usage: vk::BufferUsageFlags,
    pub handle_type: vk::ExternalMemoryHandleTypeFlags,
    pub compatible_handle_types: vk::ExternalMemoryHandleTypeFlags,
    pub features: vk::ExternalMemoryFeatureFlags,
}

impl GraphicsStorageImport {
    pub fn importable(&self) -> bool {
        self.features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
            && self.compatible_handle_types.contains(self.handle_type)
    }

    pub fn dedicated_only(&self) -> bool {
        self.features
            .contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY)
    }
}

pub(super) fn extensions_available(has: impl Fn(&std::ffi::CStr) -> bool) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    has(ash::khr::external_memory_fd::NAME) && has(ash::ext::external_memory_dma_buf::NAME)
}

pub(super) fn enabled(has: impl Fn(&std::ffi::CStr) -> bool) -> bool {
    if !cfg!(target_os = "linux")
        || std::env::var("ZELDA_NVN_DMA_BUF_STORAGE").as_deref() != Ok("1")
    {
        return false;
    }
    let fd = has(ash::khr::external_memory_fd::NAME);
    let dma_buf = has(ash::ext::external_memory_dma_buf::NAME);
    if !(fd && dma_buf) {
        eprintln!(
            "vk.dma_buf_storage declined=physical_extension_pair external_memory_fd={fd} external_memory_dma_buf={dma_buf}"
        );
    }
    fd && dma_buf
}

/// Qualify `/dev/udmabuf` + `VK_EXT_external_memory_dma_buf` direct coherent guest pool import.
/// Returns the required page alignment in bytes, or `None` if unavailable.
pub(super) fn qualify_host_import(
    loaded: &Loaded,
    adapter: &Adapter,
    extensions_enabled: bool,
    enabled_bda: bool,
) -> Option<u64> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (loaded, adapter, extensions_enabled, enabled_bda);
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        if !extensions_enabled {
            eprintln!(
                "vk host import (udmabuf): declined=missing_extensions (VK_KHR_external_memory_fd + VK_EXT_external_memory_dma_buf)"
            );
            return None;
        }
        if !enabled_bda {
            eprintln!("vk host import (udmabuf): declined=buffer_device_address_disabled");
            return None;
        }
        let Some(page_size) = SealedStorage::page_size() else {
            eprintln!("vk host import (udmabuf): declined=invalid_page_size");
            return None;
        };
        let usage = vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::TRANSFER_DST
            | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
            | vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::UNIFORM_BUFFER
            | vk::BufferUsageFlags::VERTEX_BUFFER
            | vk::BufferUsageFlags::INDEX_BUFFER;
        let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let info = vk::PhysicalDeviceExternalBufferInfo::default()
            .usage(usage)
            .handle_type(handle_type);
        let mut props = vk::ExternalBufferProperties::default();
        unsafe {
            loaded
                .instance()
                .get_physical_device_external_buffer_properties(adapter.physical, &info, &mut props)
        };
        let ext_props = props.external_memory_properties;
        let importable = ext_props
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
            && ext_props.compatible_handle_types.contains(handle_type);
        if !importable {
            eprintln!(
                "vk host import (udmabuf): declined=not_importable features={:#x} compatible={:#x}",
                ext_props.external_memory_features.as_raw(),
                ext_props.compatible_handle_types.as_raw(),
            );
            return None;
        }
        if let Err(error) = SealedStorage::exporter() {
            eprintln!("vk host import (udmabuf): declined=open_udmabuf ({error})");
            return None;
        }
        eprintln!(
            "vk host import (udmabuf): enabled alignment={page_size} features={:#x} compatible={:#x}",
            ext_props.external_memory_features.as_raw(),
            ext_props.compatible_handle_types.as_raw(),
        );
        Some(page_size)
    }
}

/// Called after successful logical creation, with the exact enabled pair.
pub(super) fn qualify(
    loaded: &Loaded,
    adapter: &Adapter,
    extensions_enabled: bool,
    enabled_bda: bool,
) -> Option<GraphicsStorageImport> {
    if !extensions_enabled {
        return None;
    }
    if !enabled_bda {
        eprintln!(
            "vk.dma_buf_storage declined=logical_device_address_disabled extensions_enabled=true"
        );
        return None;
    }
    let create_flags = vk::BufferCreateFlags::empty();
    // The read-only consumer follows NVN's BDA root/physical-range contract.
    // No vertex/index, transfer, sparse, capture-replay or export use is implied.
    let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS;
    let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    let info = vk::PhysicalDeviceExternalBufferInfo::default()
        .flags(create_flags)
        .usage(usage)
        .handle_type(handle_type);
    let mut props = vk::ExternalBufferProperties::default();
    unsafe {
        loaded
            .instance()
            .get_physical_device_external_buffer_properties(adapter.physical, &info, &mut props)
    };
    let props = props.external_memory_properties;
    let receipt = GraphicsStorageImport {
        create_flags,
        usage,
        handle_type,
        compatible_handle_types: props.compatible_handle_types,
        features: props.external_memory_features,
    };
    eprintln!(
        "vk.dma_buf_storage role=graphics_storage_read_only extensions_enabled=true flags={:#x} usage={:#x} handle_type={:#x} compatible_handle_types={:#x} features={:#x} importable={} dedicated_only={} fd_memory_types=unchecked backing=not_admitted",
        create_flags.as_raw(),
        usage.as_raw(),
        handle_type.as_raw(),
        receipt.compatible_handle_types.as_raw(),
        receipt.features.as_raw(),
        receipt.importable(),
        receipt.dedicated_only(),
    );
    Some(receipt)
}
