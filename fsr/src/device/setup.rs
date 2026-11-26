//! Attachment to an already enabled renderer device.
use super::{Gpu, PushFn};
use crate::{Error, Facts, missing};
use ash::vk;
use std::sync::Arc;

impl Gpu {
    pub(super) unsafe fn borrow(
        instance: ash::Instance,
        device: ash::Device,
        physical: vk::PhysicalDevice,
        family: u32,
        enabled: Facts,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, Error> {
        if let Some(name) = missing(&enabled) {
            return Err(Error::Requirement(name));
        }
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        if !families
            .get(family as usize)
            .is_some_and(|q| q.queue_count > 0 && q.queue_flags.contains(vk::QueueFlags::COMPUTE))
        {
            return Err(Error::Requirement("compute queue family"));
        }
        let push = push_fn(&instance, device.handle())
            .ok_or(Error::Requirement("vkCmdPushDescriptorSetKHR"))?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        Ok(Self {
            _owner: owner,
            memory_properties: unsafe { instance.get_physical_device_memory_properties(physical) },
            device,
            push,
            storage_align: props.limits.min_storage_buffer_offset_alignment.max(1),
            ubo_align: props
                .limits
                .min_uniform_buffer_offset_alignment
                .max(props.limits.min_storage_buffer_offset_alignment)
                .max(256),
        })
    }
}

fn push_fn(instance: &ash::Instance, device: vk::Device) -> Option<PushFn> {
    let pointer =
        unsafe { instance.get_device_proc_addr(device, c"vkCmdPushDescriptorSetKHR".as_ptr()) }?;
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn(), PushFn>(pointer) })
}

