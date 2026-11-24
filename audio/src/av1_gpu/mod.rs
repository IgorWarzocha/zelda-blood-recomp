// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
#![allow(unsafe_code)]
use ash::vk;
use ash::vk::native::{
    StdVideoAV1SequenceHeader, StdVideoDecodeAV1PictureInfo, StdVideoDecodeAV1ReferenceInfo,
};
use std::cell::Cell;
use std::sync::Arc;
mod device;
pub(crate) use device::VideoDevice;
mod capabilities;
pub(crate) use capabilities::nv12_size;
use capabilities::*;
mod mapped;
use mapped::Mapped;
mod admission;
use admission::{DecodeWork, ReadbackWork};
pub(crate) use admission::{IN_FLIGHT, ReadbackTicket};
mod decode;
pub(crate) mod movie;
mod published;
mod readback;
pub(crate) use published::PublishedReadback;
use published::ReadbackStorage;
mod session;
fn vk_error(context: &str) -> impl Fn(vk::Result) -> String + '_ {
    move |error| format!("{context}: {error}")
}
pub(crate) fn check_capabilities(video: &VideoDevice) -> Result<(), String> {
    let capabilities = av1_capabilities(video)?;
    if !capabilities.separate_images
        || capabilities.max_dpb_slots < SLOTS
        || capabilities.max_active_references < 7
    {
        return Err(
            "AV1 device requires separate DPB images, nine slots and seven active references"
                .into(),
        );
    }
    picture_plan(video, &capabilities)?;
    Ok(())
}
/// AV1 session with bounded, timeline-owned decode and readback admission.
pub struct Av1Decoder {
    video: Arc<VideoDevice>,
    extent: vk::Extent2D,
    session: vk::VideoSessionKHR,
    session_memory: Vec<vk::DeviceMemory>,
    parameters: vk::VideoSessionParametersKHR,
    /// The DPB, one image per slot.
    pictures: Vec<DpbPicture>,
    /// A separate decode output per slot when the DPB itself is not a
    /// readable NV12 image. Empty when output and references coincide.
    outputs: Vec<DpbPicture>,
    decode_work: Vec<DecodeWork>,
    decode_next: usize,
    size_alignment: u64,
    readbacks: Vec<ReadbackWork>,
    decode_pool: vk::CommandPool,
    transfer_pool: vk::CommandPool,
    semaphore: vk::Semaphore,
    submitted: u64,
    completed: Cell<u64>,
    /// A timeline wait already returned `TIMEOUT`. Teardown must not wait again.
    timed_out: Cell<bool>,
    /// No picture was decoded yet: the DPB layers are uninitialized and the
    /// session needs a reset.
    fresh: bool,
    /// Each slot's picture size, once a picture is decoded into it.
    decoded: [Option<vk::Extent2D>; SLOTS as usize],
}

// SAFETY: decoder writes require exclusive physical mapping ownership;
// immutable published mappings independently pin their allocation and device.
unsafe impl Send for Av1Decoder {}

/// One DPB slot's picture: its image, memory and view.
struct DpbPicture {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl DpbPicture {
    const NONE: Self = Self {
        image: vk::Image::null(),
        memory: vk::DeviceMemory::null(),
        view: vk::ImageView::null(),
    };
}

fn color_layers(base: u32, count: u32) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .base_array_layer(base)
        .layer_count(count)
}

impl Drop for Av1Decoder {
    fn drop(&mut self) {
        let video = self.video.clone();
        let device = &video.device;
        let functions = video.video.fp();
        // Lifecycle is a real consumer boundary: flush/drop must retire every
        // admitted command before freeing DPB, parameters or mapped buffers.
        // One stuck timeline costs `TIMELINE_WAIT_NS` once. A worker wait that
        // already timed out is that wait; Drop does not spend it again. The
        // session and device stay allocated while a submission may still use
        // them. Device loss retires the work.
        let waited = if self.timed_out.get() {
            Err(vk::Result::TIMEOUT)
        } else {
            self.wait_for(self.submitted, admission::TIMELINE_WAIT_NS)
        };
        match waited {
            Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST) => {}
            Err(_) => {
                std::mem::forget(self.video.clone());
                for work in &mut self.readbacks {
                    if let Some(buffer) = work.buffer.take() {
                        std::mem::forget(buffer);
                    }
                }
                return;
            }
        }
        for work in &mut self.decode_work {
            work.bitstream.destroy(&video);
        }
        for work in &mut self.readbacks {
            work.buffer.take();
        }
        // SAFETY: all admitted commands retired, or the device is lost.
        unsafe {
            if self.semaphore != vk::Semaphore::null() {
                device.destroy_semaphore(self.semaphore, None);
            }
            for pool in [self.decode_pool, self.transfer_pool] {
                if pool != vk::CommandPool::null() {
                    device.destroy_command_pool(pool, None);
                }
            }
            for picture in self.pictures.drain(..).chain(self.outputs.drain(..)) {
                if picture.view != vk::ImageView::null() {
                    device.destroy_image_view(picture.view, None);
                }
                device.destroy_image(picture.image, None);
                if picture.memory != vk::DeviceMemory::null() {
                    device.free_memory(picture.memory, None);
                }
            }
            if self.parameters != vk::VideoSessionParametersKHR::null() {
                (functions.destroy_video_session_parameters_khr)(
                    device.handle(),
                    self.parameters,
                    std::ptr::null(),
                );
            }
            if self.session != vk::VideoSessionKHR::null() {
                (functions.destroy_video_session_khr)(
                    device.handle(),
                    self.session,
                    std::ptr::null(),
                );
            }
            for memory in self.session_memory.drain(..) {
                device.free_memory(memory, None);
            }
        }
    }
}
