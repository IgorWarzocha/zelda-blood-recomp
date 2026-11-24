//! One physical custom-border slot, retained until its sampler's last consumer.
use super::*;
use std::{ffi::c_void, sync::atomic::Ordering};

type Register = unsafe extern "system" fn(
    vk::Device,
    *const vk::SamplerCustomBorderColorCreateInfoEXT<'_>,
    vk::Bool32,
    *mut u32,
) -> vk::Result;
type Unregister = unsafe extern "system" fn(vk::Device, u32);

// VK_EXT_descriptor_heap revision 1. The pinned ash bindings predate this node.
#[repr(C)]
pub(super) struct Index {
    s_type: vk::StructureType,
    p_next: *const c_void,
    index: u32,
}
impl Index {
    pub fn new(index: u32) -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_135_011),
            p_next: std::ptr::null(),
            index,
        }
    }
}
unsafe impl vk::TaggedStructure for Index {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_135_011);
}
unsafe impl vk::ExtendsSamplerCreateInfo for Index {}

pub(super) struct Lease {
    owner: Arc<DeviceLifetime>,
    registered: Option<(u32, Unregister)>,
}

impl Lease {
    pub fn new(device: &RetainedDevice, words: [u32; 4]) -> Result<Self, Error> {
        let state = &device.owner.logical.samplers;
        state
            .live_custom
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |live| {
                (live < state.caps.max_custom_border_samplers).then_some(live + 1)
            })
            .map_err(|_| {
                eprintln!(
                    "vk: custom sampler border capacity reached limit={}",
                    state.caps.max_custom_border_samplers
                );
                Error::Memory
            })?;
        let mut lease = Self {
            owner: device.owner.clone(),
            registered: None,
        };
        if device.graphics_descriptor_heap() {
            let register = unsafe {
                device.instance().get_device_proc_addr(
                    device.device().handle(),
                    c"vkRegisterCustomBorderColorEXT".as_ptr(),
                )
            }
            .ok_or(Error::Unsupported)?;
            let unregister = unsafe {
                device.instance().get_device_proc_addr(
                    device.device().handle(),
                    c"vkUnregisterCustomBorderColorEXT".as_ptr(),
                )
            }
            .ok_or(Error::Unsupported)?;
            let register: Register = unsafe { std::mem::transmute(register) };
            let unregister: Unregister = unsafe { std::mem::transmute(unregister) };
            let info = vk::SamplerCustomBorderColorCreateInfoEXT::default()
                .custom_border_color(vk::ClearColorValue { uint32: words })
                .format(vk::Format::UNDEFINED);
            // RADV 26.2.5 also uses the incoming value as its exhausted-table sentinel.
            let mut index = state.caps.max_custom_border_samplers;
            unsafe { register(device.device().handle(), &info, vk::FALSE, &mut index) }
                .result()
                .map_err(|error| {
                    eprintln!("vk: custom sampler border registration failed: {error:?}");
                    Error::Memory
                })?;
            if index >= state.caps.max_custom_border_samplers {
                return Err(super::decline(
                    "driver returned an invalid custom border index",
                ));
            }
            lease.registered = Some((index, unregister));
        }
        Ok(lease)
    }

    pub fn index(&self) -> Option<u32> {
        self.registered.map(|(index, _)| index)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some((index, unregister)) = self.registered {
            unsafe { unregister(self.owner.logical.device.handle(), index) };
        }
        self.owner
            .logical
            .samplers
            .live_custom
            .fetch_sub(1, Ordering::AcqRel);
    }
}
