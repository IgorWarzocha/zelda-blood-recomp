//! Physical compatibility for one prospective NVN read-only storage class.
//! No file, allocation, buffer or imported bytes are created by this query.
use crate::gpu::{adapter::Adapter, instance::Loaded};
use ash::vk;

#[cfg(target_os = "linux")]
pub use payload::{SealedStorage, StorageExporter};
#[cfg(target_os = "linux")]
mod payload;

pub(super) fn extensions_available(has: impl Fn(&std::ffi::CStr) -> bool) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    has(ash::khr::external_memory_fd::NAME) && has(ash::ext::external_memory_dma_buf::NAME)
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
