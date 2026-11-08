//! Logical device, queue, and command pool.

use ash::vk;

use super::adapter::Adapter;
use super::instance::Loaded;
use crate::error::Error;

pub(super) struct Logical {
    pub(super) device: ash::Device,
    pub(super) queue: vk::Queue,
    pub(super) family: u32,
    pub(super) pool: vk::CommandPool,
    pub(super) command: vk::CommandBuffer,
    pub(super) swapchain: ash::khr::swapchain::Device,
    pub(super) view_2d: bool,
}

impl Logical {
    pub(super) fn open(loaded: &Loaded, adapter: &Adapter) -> Result<Self, Error> {
        let mut extensions = vec![ash::khr::swapchain::NAME.as_ptr()];
        if adapter.view_2d {
            extensions.push(ash::ext::image_2d_view_of_3d::NAME.as_ptr());
        }
        let mut rendering = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let mut timeline = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
        let mut view = vk::PhysicalDeviceImage2DViewOf3DFeaturesEXT::default()
            .image2_d_view_of3_d(true)
            .sampler2_d_view_of3_d(true);
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut rendering)
            .push_next(&mut timeline);
        if adapter.view_2d {
            features = features.push_next(&mut view);
        }
        let priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(adapter.family)
            .queue_priorities(&priorities);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_info))
            .enabled_extension_names(&extensions)
            .push_next(&mut features);
        let device = unsafe {
            loaded
                .instance()
                .create_device(adapter.physical, &info, None)
        }
        .map_err(open_err)?;
        let queue = unsafe { device.get_device_queue(adapter.family, 0) };
        let pool = command_pool(&device, adapter.family)?;
        let command = command_buffer(&device, pool)?;
        let swapchain = ash::khr::swapchain::Device::new(loaded.instance(), &device);
        Ok(Self {
            device,
            queue,
            family: adapter.family,
            pool,
            command,
            swapchain,
            view_2d: adapter.view_2d,
        })
    }

    pub(super) fn destroy(&self) {
        unsafe {
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}

fn command_pool(device: &ash::Device, family: u32) -> Result<vk::CommandPool, Error> {
    let info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    unsafe { device.create_command_pool(&info, None) }.map_err(open_err)
}

fn command_buffer(device: &ash::Device, pool: vk::CommandPool) -> Result<vk::CommandBuffer, Error> {
    let info = vk::CommandBufferAllocateInfo::default()
        .command_pool(pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    let mut buffers = unsafe { device.allocate_command_buffers(&info) }.map_err(open_err)?;
    buffers.pop().ok_or(Error::Device)
}

fn open_err(result: vk::Result) -> Error {
    eprintln!("vk logical device: {result:?}");
    Error::Device
}
