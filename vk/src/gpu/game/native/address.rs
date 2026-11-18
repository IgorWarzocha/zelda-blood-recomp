//! Buffer address exposure and comparison-only immutable-input alignment.
use super::{Error, GameRenderer, vk};

impl GameRenderer {
    pub fn buffer_device_address(&self, id: u64, offset: u64, size: u64) -> Result<u64, Error> {
        if self.is_faulted() || !self.logical.buffer_device_address {
            return Err(Error::Unsupported);
        }
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        if buffer.is_cached_copy_source() {
            return Err(Error::Unsupported);
        }
        if size == 0 || offset.checked_add(size).is_none_or(|end| end > buffer.size) {
            return Err(Error::Memory);
        }
        if buffer
            .sparse
            .as_ref()
            .is_some_and(|pages| !pages.covers(offset, size))
        {
            eprintln!(
                "vk sparse BDA rejected unadmitted range buffer={id} offset={offset:#x} size={size:#x}"
            );
            return Err(Error::Memory);
        }
        let info = vk::BufferDeviceAddressInfo::default().buffer(buffer.buffer);
        let address = unsafe { self.logical.device.get_buffer_device_address(&info) };
        if address == 0 {
            return Err(Error::Memory);
        }
        crate::gpu::buffer::address_ledger::refresh(buffer, Some(id), "address-exposed");
        address.checked_add(offset).ok_or(Error::Memory)
    }
}

impl GameRenderer {
    /// The reference supplies alignment metadata only. Sparse references need
    /// no committed pages, but the selected consumer keeps ordinary BDA gates.
    /// Return no reference address and grant no physical use or completion.
    pub fn buffer_binding_alignment_matches(
        &self,
        reference: (u64, u64, u64),
        consumer: (u64, u64, u64),
        alignment: u64,
    ) -> Result<bool, Error> {
        if self.is_faulted() || !self.logical.buffer_device_address {
            return Err(Error::Unsupported);
        }
        if !alignment.is_power_of_two() {
            return Err(Error::Memory);
        }
        let (id, offset, size) = reference;
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        if buffer.is_cached_copy_source() {
            return Err(Error::Unsupported);
        }
        if size == 0 || offset.checked_add(size).is_none_or(|end| end > buffer.size) {
            return Err(Error::Memory);
        }
        // VUID-vkGetBufferDeviceAddress-bufferDeviceAddress-03324 permits
        // sparse buffers without fully bound memory. Ordinary non-sparse
        // buffers already own their bound allocation at creation.
        let info = vk::BufferDeviceAddressInfo::default().buffer(buffer.buffer);
        let reference = unsafe { self.logical.device.get_buffer_device_address(&info) };
        if reference == 0 {
            return Err(Error::Memory);
        }
        let reference = reference.checked_add(offset).ok_or(Error::Memory)?;
        let actual = self.buffer_device_address(consumer.0, consumer.1, consumer.2)?;
        Ok((reference ^ actual) & (alignment - 1) == 0)
    }
}
