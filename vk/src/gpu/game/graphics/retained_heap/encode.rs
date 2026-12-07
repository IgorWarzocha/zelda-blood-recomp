//! Driver-encoded descriptors belong to a resource incarnation and device.
use super::{RetainedDevice, descriptor_geometry};
use crate::{
    Error,
    gpu::descriptor_heap::{Bytes, ImageInfo, ResourceInfo},
};
use ash::vk;
use std::sync::Arc;

/// Immutable descriptor bytes. The resource owner must outlive every use.
#[derive(Clone)]
pub struct HeapDescriptor {
    pub(super) owner: u64,
    pub(super) kind: vk::DescriptorType,
    pub(super) bytes: Arc<Bytes>,
}

impl HeapDescriptor {
    /// Separately owned immutable metadata; the shared GPU heap is budgeted once.
    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Bytes>() + self.bytes.as_slice().len().div_ceil(8) * 8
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
        })
    }
}
