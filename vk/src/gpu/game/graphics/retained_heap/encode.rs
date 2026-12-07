//! Driver-encoded descriptors belong to a resource incarnation and device.
use super::{RetainedDevice, descriptor_geometry};
use crate::{
    Error,
    gpu::descriptor_heap::{AddressRange, Bytes, ImageInfo, ResourceInfo},
};
use ash::vk;
use std::sync::{Arc, OnceLock};

/// Immutable descriptor bytes. The resource owner must outlive every use.
#[derive(Clone)]
pub struct HeapDescriptor {
    pub(super) owner: u64,
    pub(super) kind: vk::DescriptorType,
    pub(super) bytes: Arc<Bytes>,
    pub(super) resident: Arc<OnceLock<Arc<super::resident::Cell>>>,
}

impl HeapDescriptor {
    /// Separately owned immutable metadata; the shared GPU heap is budgeted once.
    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Bytes>()
            + self.bytes.as_slice().len().div_ceil(8) * 8
            + std::mem::size_of::<OnceLock<Arc<super::resident::Cell>>>()
            + self
                .resident
                .get()
                .map_or(0, |_| std::mem::size_of::<super::resident::Cell>())
    }
}

impl RetainedDevice {
    /// Encode the exact sampled/storage view and the layout used by its consumers.
    ///
    /// # Safety
    /// The raw view (including its chain) and layout must be valid for this
    /// descriptor kind on this device. This path is for ordinary single
    /// descriptors, not subsampled or YCbCr-converted views.
    pub unsafe fn encode_heap_image(
        &self,
        kind: vk::DescriptorType,
        view: &vk::ImageViewCreateInfo<'_>,
        layout: vk::ImageLayout,
    ) -> Result<HeapDescriptor, Error> {
        if !matches!(
            kind,
            vk::DescriptorType::SAMPLED_IMAGE | vk::DescriptorType::STORAGE_IMAGE
        ) {
            return Err(Error::Unsupported);
        }
        self.encode_heap_resource(
            kind,
            &ResourceInfo::new(kind, &ImageInfo::new(view, layout)),
        )
    }

    /// Unused sampler slots. `vkWriteSamplerDescriptorsEXT` takes create-info
    /// structs, not nullable elements, so this is a nearest clamp-to-edge
    /// sampler rather than a null pointer.
    pub fn encode_heap_null_sampler(&self) -> Result<HeapDescriptor, Error> {
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::NEAREST)
            .min_filter(vk::Filter::NEAREST)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE);
        unsafe { self.encode_heap_sampler(&info) }
    }

    /// Request Vulkan's null sampled-image encoding, not zero bytes or a dummy view.
    pub fn encode_heap_null_sampled_image(&self) -> Result<HeapDescriptor, Error> {
        if !self.owner.logical.null_descriptor {
            return Err(Error::Unsupported);
        }
        let kind = vk::DescriptorType::SAMPLED_IMAGE;
        self.encode_heap_resource(
            kind,
            &ResourceInfo::new(kind, std::ptr::null::<ImageInfo<'_>>()),
        )
    }

    /// Encode an ordinary uniform or storage buffer descriptor.
    ///
    /// # Safety
    /// The address range must belong to a live buffer on this device with the
    /// corresponding uniform or storage usage and lie within its allocation.
    pub unsafe fn encode_heap_buffer(
        &self,
        kind: vk::DescriptorType,
        address: u64,
        size: u64,
    ) -> Result<HeapDescriptor, Error> {
        self.validate_heap_buffer(kind, address, size)?;
        self.encode_heap_resource(
            kind,
            &ResourceInfo::new(kind, &AddressRange { address, size }),
        )
    }

    /// Qualify immutable buffer operands without creating descriptor bytes.
    pub fn validate_heap_buffer(
        &self,
        kind: vk::DescriptorType,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        let limits = &self.owner.logical.limits;
        let (alignment, limit) = match kind {
            vk::DescriptorType::UNIFORM_BUFFER => (
                limits.min_uniform_buffer_offset_alignment,
                limits.max_uniform_buffer_range,
            ),
            vk::DescriptorType::STORAGE_BUFFER => (
                limits.min_storage_buffer_offset_alignment,
                limits.max_storage_buffer_range,
            ),
            _ => return Err(Error::Unsupported),
        };
        if size == 0
            || size > u64::from(limit)
            || address == 0
            || address % alignment.max(1) != 0
            || address.checked_add(size).is_none()
        {
            return Err(Error::Memory);
        }
        Ok(())
    }

    /// # Safety
    /// The raw sampler and its chain must be valid for heap encoding on this device.
    pub unsafe fn encode_heap_sampler(
        &self,
        info: &vk::SamplerCreateInfo<'_>,
    ) -> Result<HeapDescriptor, Error> {
        let heap = self.graphics_heap()?;
        let kind = vk::DescriptorType::SAMPLER;
        let (size, _) = descriptor_geometry(&heap.properties, kind)?;
        let mut bytes = Bytes::new(size)?;
        heap.sampler(self.device(), info, bytes.as_mut_slice())?;
        Ok(HeapDescriptor {
            owner: self.trace_owner(),
            kind,
            bytes: Arc::new(bytes),
            resident: Arc::new(OnceLock::new()),
        })
    }

    fn encode_heap_resource(
        &self,
        kind: vk::DescriptorType,
        info: &ResourceInfo,
    ) -> Result<HeapDescriptor, Error> {
        let heap = self.graphics_heap()?;
        let (size, _) = descriptor_geometry(&heap.properties, kind)?;
        let mut bytes = Bytes::new(size)?;
        heap.resource(self.device(), info, bytes.as_mut_slice())?;
        Ok(HeapDescriptor {
            owner: self.trace_owner(),
            kind,
            bytes: Arc::new(bytes),
            resident: Arc::new(OnceLock::new()),
        })
    }
}
