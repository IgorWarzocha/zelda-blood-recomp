//! A physical buffer's virtual address survives logical pool reuse and sparse binds.
use super::Buffer;
use ash::vk;

impl Buffer {
    /// Query only on existing address-capable routes. This retains immutable
    /// handle metadata, never current bounds, sparse residency or completion.
    pub(in crate::gpu) fn device_address(&self, device: &ash::Device) -> vk::DeviceAddress {
        *self.device_address.get_or_init(|| unsafe {
            device.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(self.buffer),
            )
        })
    }
}
