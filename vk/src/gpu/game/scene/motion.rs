//! Depth- and radiance-qualified camera reprojection for FSR history.
//!
//! Recordings must execute, in order, on one queue. The caller proves fault-checked
//! physical slot completion before reuse, orders guest images in GENERAL, retains
//! guest image owners, and retires every recorded use before dropping this owner.
//! Capture depth at its defining draw; record motion at the final HDR consumer.
mod depth;
mod pass;
mod resources;
mod sync;

use super::camera::MOTION_CAMERA_BYTES;
use crate::Error;
use ash::vk;
use depth::DepthCaptures;
use pass::Pass;
use resources::{Image, Sampler};

const SLOTS: usize = 8;

pub(super) struct MotionCamera {
    /// GPU-produced, immutable through completion; one std140 Camera block.
    /// See camera.comp. Includes clip transforms for reciprocal surface checks.
    /// Matrices are column-major;
    /// guest clip Z is [-W,+W], screen Y points down. Jitter is previous-current
    /// in full-render pixels. The producer orders shader writes to uniform reads.
    pub buffer: vk::Buffer,
    pub offset: u64,
}

pub(super) struct Motion {
    device: ash::Device,
    color: Image,
    depth: DepthCaptures,
    motion: Image,
    surfaces: [Image; 2],
    evidence: Image,
    prepare: Pass,
    estimate: Pass,
    sampler: Sampler,
    uniform_alignment: u64,
    sources: Sources,
    bank: usize,
    initialized: bool,
}

struct Sources {
    device: ash::Device,
    views: [vk::ImageView; SLOTS],
}

impl Drop for Sources {
    fn drop(&mut self) {
        unsafe {
            for view in self.views {
                self.device.destroy_image_view(view, None);
            }
        }
    }
}

impl Motion {
    pub(super) fn new(
        device: ash::Device,
        allocator: &crate::gpu::memory::DeviceAllocator,
        width: u32,
        height: u32,
        uniform_alignment: u64,
        capture: Option<super::super::graphics::DeviceComputeCapture<'_>>,
        motion_readback: bool,
    ) -> Result<Self, Error> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 || uniform_alignment > 65536
        {
            return Err(Error::Unsupported);
        }
        let sampled = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
        let storage = vk::DescriptorType::STORAGE_IMAGE;
        let prepare = Pass::new(
            &device,
            capture.map(|c| c.with_source("vk.scene_prepare")),
            include_bytes!(concat!(env!("OUT_DIR"), "/scene-prepare.comp.spv")),
            &[
                sampled,
                sampled,
                storage,
                storage,
                vk::DescriptorType::UNIFORM_BUFFER,
            ],
            0,
            SLOTS as u32,
        )?;
        let estimate = Pass::new(
            &device,
            capture.map(|c| c.with_source("vk.scene_motion")),
            include_bytes!(concat!(env!("OUT_DIR"), "/scene-motion.comp.spv")),
            &[
                sampled,
                sampled,
                sampled,
                storage,
                storage,
                vk::DescriptorType::UNIFORM_BUFFER,
            ],
            4,
            SLOTS as u32,
        )?;
        let sampler = Sampler::new(&device)?;
        let make = |w, h, format, usage, aspect| {
            Image::new(&device, allocator, w, h, format, usage, aspect)
        };
        let color_aspect = vk::ImageAspectFlags::COLOR;
        let store = vk::ImageUsageFlags::STORAGE;
        let color = make(
            width,
            height,
            vk::Format::R16G16B16A16_SFLOAT,
            store,
            color_aspect,
        )?;
        let depth = DepthCaptures::new(&device, allocator, width, height, motion_readback)?;
        let motion_usage = store
            | if motion_readback {
                vk::ImageUsageFlags::TRANSFER_SRC
            } else {
                vk::ImageUsageFlags::empty()
            };
        let motion = make(
            width,
            height,
            vk::Format::R16G16_SFLOAT,
            motion_usage,
            color_aspect,
        )?;
        let surface = || {
            make(
                width,
                height,
                vk::Format::R16G16_SFLOAT,
                store,
                color_aspect,
            )
        };
        let surfaces = [surface()?, surface()?];
        let evidence = make(
            width,
            height,
            vk::Format::R16G16B16A16_SFLOAT,
            motion_usage,
            color_aspect,
        )?;
        let sources = Sources {
            device: device.clone(),
            views: [vk::ImageView::null(); SLOTS],
        };
        Ok(Self {
            device,
            color,
            depth,
            motion,
            surfaces,
            evidence,
            prepare,
            estimate,
            sampler,
            uniform_alignment: uniform_alignment.max(1),
            sources,
            bank: 0,
            initialized: false,
        })
    }

    pub(super) fn color(&self) -> fsr::View {
        self.color.view()
    }
    pub(super) fn depth(&self, slot: usize) -> fsr::View {
        self.depth.view(slot)
    }
    pub(super) fn motion(&self) -> fsr::View {
        self.motion.view()
    }
    pub(super) fn flow(&self) -> fsr::View {
        self.evidence.view()
    }

    pub(super) fn capture_depth(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        source_depth: vk::Image,
    ) -> Result<(), Error> {
        self.depth
            .capture(&self.device, command, slot, source_depth)
    }

    pub(super) fn record(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        source_color: vk::Image,
        camera: &MotionCamera,
        reset: bool,
    ) -> Result<(), Error> {
        if slot >= SLOTS
            || command == vk::CommandBuffer::null()
            || source_color == vk::Image::null()
            || camera.buffer == vk::Buffer::null()
            || camera.offset % self.uniform_alignment != 0
            || camera.offset.checked_add(MOTION_CAMERA_BYTES).is_none()
        {
            return Err(Error::Unsupported);
        }
        let depth = self.depth.captured(slot)?;
        // The only fallible recording operation precedes every command/state mutation.
        let source = resources::source_view(
            &self.device,
            source_color,
            vk::Format::B10G11R11_UFLOAT_PACK32,
            vk::ImageAspectFlags::COLOR,
        )?;
        unsafe {
            self.device
                .destroy_image_view(self.sources.views[slot], None);
        }
        self.sources.views[slot] = source;
        let reset = reset || !self.initialized;
        sync::begin(&self.device, command, self.images(), !self.initialized);
        self.initialized = true;
        let camera_uniform = vk::DescriptorBufferInfo {
            buffer: camera.buffer,
            offset: camera.offset,
            range: MOTION_CAMERA_BYTES,
        };
        self.prepare.bind(
            command,
            slot,
            self.sampler.handle,
            &[source, depth.view],
            &[self.color.view, self.surfaces[self.bank].view],
            Some(camera_uniform),
        );
        self.dispatch(command, &self.color);
        sync::compute(
            &self.device,
            command,
            &[&self.color, &self.surfaces[self.bank]],
        );
        self.estimate.bind(
            command,
            slot,
            self.sampler.handle,
            &[
                self.surfaces[self.bank].view,
                self.surfaces[self.bank ^ 1].view,
                depth.view,
            ],
            &[self.evidence.view, self.motion.view],
            Some(camera_uniform),
        );
        unsafe {
            self.device.cmd_push_constants(
                command,
                self.estimate.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &u32::from(reset).to_ne_bytes(),
            );
        }
        self.dispatch(command, &self.motion);
        sync::compute(&self.device, command, &[&self.evidence, &self.motion]);
        self.depth.consume(slot);
        self.bank ^= 1;
        Ok(())
    }

    fn images(&self) -> impl Iterator<Item = &Image> {
        [&self.color, &self.motion, &self.evidence]
            .into_iter()
            .chain(&self.surfaces)
    }

    fn dispatch(&self, command: vk::CommandBuffer, image: &Image) {
        unsafe {
            self.device.cmd_dispatch(
                command,
                image.width.div_ceil(8),
                image.height.div_ceil(8),
                1,
            );
        }
    }
}
