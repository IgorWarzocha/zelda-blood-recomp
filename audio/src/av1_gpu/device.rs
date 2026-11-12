// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
//! AV1 decoding on the GPU's video engine (Vulkan Video).
//!
//! The guest's movies are AV1 Main, 8-bit 4:2:0. A parser (`echora-av1`)
//! reads each frame's headers into the Vulkan Video standard structures;
//! this module owns the decode session, its picture buffer (DPB) and the
//! bitstream buffer, records `vkCmdDecodeVideoKHR` on a decode queue and
//! reads finished pictures back as NV12.
//!
//! Decoding has a Vulkan device of its own (`VideoDevice`) with only a
//! decode queue and a copy queue, so it never shares a queue with the
//! renderer and runs on whichever thread decodes the movie.

use std::sync::{Arc, Mutex};

use ash::vk;

fn vk_error(context: &str) -> impl Fn(vk::Result) -> String + '_ {
    move |error| format!("{context}: {error}")
}

/// A Vulkan device whose queue families decode AV1 and copy.
pub struct VideoDevice {
    pub(super) _entry: ash::Entry,
    pub(super) instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    pub name: String,
    pub decode_family: u32,
    pub(super) decode_queue: Mutex<vk::Queue>,
    pub transfer_family: u32,
    pub(super) transfer_queue: Mutex<vk::Queue>,
    pub(super) video_instance: ash::khr::video_queue::Instance,
    pub(super) video: ash::khr::video_queue::Device,
    pub(super) decode: ash::khr::video_decode_queue::Device,
    pub(super) memory: vk::PhysicalDeviceMemoryProperties,
}

const EXTENSIONS: [&std::ffi::CStr; 3] = [
    ash::khr::video_queue::NAME,
    ash::khr::video_decode_queue::NAME,
    ash::khr::video_decode_av1::NAME,
];

impl VideoDevice {
    /// The first device (discrete GPUs first) with an AV1 decode queue.
    pub fn new() -> Result<Arc<Self>, String> {
        // SAFETY: loads the system Vulkan loader.
        let entry =
            unsafe { ash::Entry::load() }.map_err(|error| format!("Vulkan loader: {error}"))?;
        let application = vk::ApplicationInfo::default()
            .application_name(c"zelda-video")
            .api_version(vk::API_VERSION_1_3);
        let instance_info = vk::InstanceCreateInfo::default().application_info(&application);
        // SAFETY: valid create info; the instance is destroyed in Drop.
        let instance = unsafe { entry.create_instance(&instance_info, None) }
            .map_err(vk_error("vkCreateInstance"))?;
        match Self::with_instance(&instance) {
            Ok((physical, decode_family, transfer_family, name)) => Self::create(
                entry,
                instance,
                physical,
                decode_family,
                transfer_family,
                name,
            ),
            Err(error) => {
                // SAFETY: nothing was created from the instance.
                unsafe { instance.destroy_instance(None) };
                Err(error)
            }
        }
    }

    fn with_instance(
        instance: &ash::Instance,
    ) -> Result<(vk::PhysicalDevice, u32, u32, String), String> {
        // SAFETY: the instance is live for these queries.
        let mut physicals = unsafe { instance.enumerate_physical_devices() }
            .map_err(vk_error("vkEnumeratePhysicalDevices"))?;
        physicals.sort_by_key(|physical| {
            // SAFETY: as above.
            match unsafe { instance.get_physical_device_properties(*physical) }.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 0,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                _ => 2,
            }
        });
        for physical in physicals {
            // SAFETY: as above.
            let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }
                .map_err(vk_error("vkEnumerateDeviceExtensionProperties"))?;
            let has = |name: &std::ffi::CStr| {
                extensions
                    .iter()
                    .any(|extension| extension.extension_name_as_c_str() == Ok(name))
            };
            if !EXTENSIONS.into_iter().all(has) {
                continue;
            }
            // SAFETY: as above.
            let count =
                unsafe { instance.get_physical_device_queue_family_properties2_len(physical) };
            let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
            let mut properties: Vec<_> = video
                .iter_mut()
                .map(|video| vk::QueueFamilyProperties2::default().push_next(video))
                .collect();
            // SAFETY: `properties` has the reported length, each chained to
            // its video properties.
            unsafe {
                instance.get_physical_device_queue_family_properties2(physical, &mut properties)
            };
            let flags: Vec<vk::QueueFlags> = properties
                .iter()
                .map(|family| family.queue_family_properties.queue_flags)
                .collect();
            drop(properties);
            let Some(decode) = (0..count).find(|&index| {
                flags[index].contains(vk::QueueFlags::VIDEO_DECODE_KHR)
                    && video[index]
                        .video_codec_operations
                        .contains(vk::VideoCodecOperationFlagsKHR::DECODE_AV1)
            }) else {
                continue;
            };
            // A copy-only family (the DMA engine) when there is one.
            let copies = |index: &usize| {
                flags[*index].intersects(
                    vk::QueueFlags::TRANSFER | vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE,
                )
            };
            let transfer = (0..count)
                .filter(copies)
                .min_by_key(|&index| {
                    flags[index].intersects(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
                })
                .ok_or("no queue family copies")?;
            // SAFETY: as above.
            let properties = unsafe { instance.get_physical_device_properties(physical) };
            let name = properties
                .device_name_as_c_str()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Ok((physical, decode as u32, transfer as u32, name));
        }
        Err("no device decodes AV1 (VK_KHR_video_decode_av1)".into())
    }

    fn create(
        entry: ash::Entry,
        instance: ash::Instance,
        physical: vk::PhysicalDevice,
        decode_family: u32,
        transfer_family: u32,
        name: String,
    ) -> Result<Arc<Self>, String> {
        let priorities = [1.0f32];
        let mut queues = vec![
            vk::DeviceQueueCreateInfo::default()
                .queue_family_index(decode_family)
                .queue_priorities(&priorities),
        ];
        if transfer_family != decode_family {
            queues.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(transfer_family)
                    .queue_priorities(&priorities),
            );
        }
        let extensions: Vec<_> = EXTENSIONS.iter().map(|name| name.as_ptr()).collect();
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default().synchronization2(true);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&extensions)
            .push_next(&mut features13);
        // SAFETY: valid create info; the device is destroyed in Drop.
        let device = match unsafe { instance.create_device(physical, &info, None) } {
            Ok(device) => device,
            Err(error) => {
                // SAFETY: nothing else was created from the instance.
                unsafe { instance.destroy_instance(None) };
                return Err(format!("vkCreateDevice (video): {error}"));
            }
        };
        // SAFETY: both families were requested with one queue each.
        let (decode_queue, transfer_queue) = unsafe {
            (
                device.get_device_queue(decode_family, 0),
                device.get_device_queue(transfer_family, 0),
            )
        };
        // SAFETY: a live physical device.
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        Ok(Arc::new(Self {
            video_instance: ash::khr::video_queue::Instance::new(&entry, &instance),
            video: ash::khr::video_queue::Device::new(&instance, &device),
            decode: ash::khr::video_decode_queue::Device::new(&instance, &device),
            _entry: entry,
            instance,
            physical,
            device,
            name,
            decode_family,
            decode_queue: Mutex::new(decode_queue),
            transfer_family,
            transfer_queue: Mutex::new(transfer_queue),
            memory,
        }))
    }

    pub(super) fn memory_type(&self, bits: u32, wanted: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.memory.memory_type_count).find(|&index| {
            bits & (1 << index) != 0
                && self.memory.memory_types[index as usize]
                    .property_flags
                    .contains(wanted)
        })
    }

    /// Device-local memory for `requirements` (any memory it allows, if
    /// none is device-local).
    pub(super) fn allocate_local(
        &self,
        requirements: vk::MemoryRequirements,
    ) -> Result<vk::DeviceMemory, String> {
        let bits = requirements.memory_type_bits;
        let index = self
            .memory_type(bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .or_else(|| self.memory_type(bits, vk::MemoryPropertyFlags::empty()))
            .ok_or("no memory type for a video resource")?;
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: valid allocate info; freed by the owner.
        unsafe { self.device.allocate_memory(&info, None) }
            .map_err(vk_error("vkAllocateMemory (video)"))
    }

    pub(super) fn submit(
        &self,
        queue: &Mutex<vk::Queue>,
        command: vk::CommandBuffer,
        fence: vk::Fence,
        semaphore: vk::Semaphore,
        has_previous: bool,
    ) -> Result<(), String> {
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(command)];
        let dependency = [vk::SemaphoreSubmitInfo::default()
            .semaphore(semaphore)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let waits = if has_previous { &dependency[..] } else { &[] };
        // Fences protect host reuse; this semaphore carries device-memory
        // dependencies between the decode engine and the transfer engine.
        let submit = [vk::SubmitInfo2::default()
            .command_buffer_infos(&commands)
            .wait_semaphore_infos(waits)
            .signal_semaphore_infos(&dependency)];
        let queue = queue.lock().unwrap_or_else(|poison| poison.into_inner());
        // SAFETY: the queue is held; the command buffer is recorded and the
        // fence unsignaled.
        unsafe {
            self.device
                .reset_fences(&[fence])
                .map_err(vk_error("vkResetFences"))?;
            self.device
                .queue_submit2(*queue, &submit, fence)
                .map_err(vk_error("vkQueueSubmit2 (video)"))?;
        }
        drop(queue);
        // SAFETY: the fence belongs to this device.
        unsafe { self.device.wait_for_fences(&[fence], true, u64::MAX) }
            .map_err(vk_error("vkWaitForFences (video)"))
    }
}

impl Drop for VideoDevice {
    fn drop(&mut self) {
        // SAFETY: decoders hold an Arc, so none outlives the device.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
