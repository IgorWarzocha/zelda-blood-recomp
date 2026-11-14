//! Native camera-seeded optical flow of the guest's unfiltered HDR scene.
//!
//! Recordings must execute, in order, on one queue. The caller proves fault-checked
//! physical slot completion before reuse, orders guest images in GENERAL, retains
//! guest image owners, and retires every recorded use before dropping this owner.
mod pass;
mod resources;
mod sync;

use crate::Error;
use ash::vk;
use pass::Pass;
use resources::{Image, Sampler};

const LEVELS: usize = 5;
const SLOTS: usize = 8;

pub(super) struct MotionCamera {
    /// GPU-produced, immutable through completion; five std140 Camera chunks.
    /// Each chunk is 176 bytes: inverse_current, previous_clip, extent, jitter,
    /// depth (near, far, history-valid, padding). Matrices are column-major;
    /// guest clip Z is [-W,+W], screen Y points down. Jitter is previous-current
    /// in full-render pixels. The producer orders shader writes to uniform reads.
    pub buffer: vk::Buffer,
    pub offset: u64,
    pub stride: u64,
}

pub(super) struct Motion {
    device: ash::Device,
    color: Image,
    depth: Image,
    motion: Image,
    pyramid: Vec<Vec<Image>>,
    flow: Vec<Image>,
    prepare: Pass,
    reduce: Pass,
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
        memory: vk::PhysicalDeviceMemoryProperties,
        width: u32,
        height: u32,
        uniform_alignment: u64,
    ) -> Result<Self, Error> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 || uniform_alignment > 65536
        {
            return Err(Error::Unsupported);
        }
        let sampled = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
        let storage = vk::DescriptorType::STORAGE_IMAGE;
        let prepare = Pass::new(
            &device,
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
        let reduce = Pass::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/scene-pyramid.comp.spv")),
            &[sampled, storage],
            0,
            (SLOTS * LEVELS) as u32,
        )?;
        let estimate = Pass::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/scene-motion.comp.spv")),
            &[
                sampled,
                sampled,
                sampled,
                sampled,
                storage,
                storage,
                vk::DescriptorType::UNIFORM_BUFFER,
            ],
            4,
            (SLOTS * LEVELS) as u32,
        )?;
        let sampler = Sampler::new(&device)?;
        let make =
            |w, h, format, usage, aspect| Image::new(&device, &memory, w, h, format, usage, aspect);
        let color_aspect = vk::ImageAspectFlags::COLOR;
        let store = vk::ImageUsageFlags::STORAGE;
        let color = make(
            width,
            height,
            vk::Format::R16G16B16A16_SFLOAT,
            store,
            color_aspect,
        )?;
        let depth = make(
            width,
            height,
            vk::Format::D32_SFLOAT,
            vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::DEPTH,
        )?;
        let motion = make(
            width,
            height,
            vk::Format::R16G16_SFLOAT,
            store,
            color_aspect,
        )?;
        let mut pyramid = Vec::with_capacity(2);
        for _ in 0..2 {
            let mut bank = Vec::with_capacity(LEVELS);
            for level in 0..LEVELS {
                bank.push(make(
                    width.div_ceil(1 << level),
                    height.div_ceil(1 << level),
                    vk::Format::R16G16_SFLOAT,
                    store,
                    color_aspect,
                )?);
            }
            pyramid.push(bank);
        }
        let mut flow = Vec::with_capacity(LEVELS);
        for level in 0..LEVELS {
            flow.push(make(
                width.div_ceil(1 << level),
                height.div_ceil(1 << level),
                vk::Format::R16G16B16A16_SFLOAT,
                store,
                color_aspect,
            )?);
        }
        let sources = Sources {
            device: device.clone(),
            views: [vk::ImageView::null(); SLOTS],
        };
        Ok(Self {
            device,
            color,
            depth,
            motion,
            pyramid,
            flow,
            prepare,
            reduce,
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
    pub(super) fn depth(&self) -> fsr::View {
        self.depth.view()
    }
    pub(super) fn motion(&self) -> fsr::View {
        self.motion.view()
    }

    pub(super) fn record(
        &mut self,
        command: vk::CommandBuffer,
        slot: usize,
        source_color: vk::Image,
        source_depth: vk::Image,
        camera: &MotionCamera,
        reset: bool,
    ) -> Result<(), Error> {
        if slot >= SLOTS
            || command == vk::CommandBuffer::null()
            || source_color == vk::Image::null()
            || source_depth == vk::Image::null()
            || camera.buffer == vk::Buffer::null()
            || camera.stride < 176
            || camera.stride % self.uniform_alignment != 0
            || camera.offset % self.uniform_alignment != 0
            || camera
                .stride
                .checked_mul((LEVELS - 1) as u64)
                .and_then(|span| camera.offset.checked_add(span))
                .and_then(|end| end.checked_add(176))
                .is_none()
        {
            return Err(Error::Unsupported);
        }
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
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::DEPTH,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        let copy = vk::ImageCopy::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .extent(vk::Extent3D {
                width: self.depth.width,
                height: self.depth.height,
                depth: 1,
            });
        unsafe {
            self.device.cmd_copy_image(
                command,
                source_depth,
                vk::ImageLayout::GENERAL,
                self.depth.image,
                vk::ImageLayout::GENERAL,
                &[copy],
            );
        }
        sync::publish(
            &self.device,
            command,
            &[&self.depth],
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_WRITE,
        );
        self.prepare.bind(
            command,
            slot,
            self.sampler.handle,
            &[source, self.depth.view],
            &[self.color.view, self.pyramid[self.bank][0].view],
            Some(vk::DescriptorBufferInfo {
                buffer: camera.buffer,
                offset: camera.offset,
                range: 176,
            }),
        );
        self.dispatch(command, &self.color);
        sync::compute(
            &self.device,
            command,
            &[&self.color, &self.pyramid[self.bank][0]],
        );
        for level in 1..LEVELS {
            let image = &self.pyramid[self.bank][level];
            self.reduce.bind(
                command,
                slot * LEVELS + level,
                self.sampler.handle,
                &[self.pyramid[self.bank][level - 1].view],
                &[image.view],
                None,
            );
            self.dispatch(command, image);
            sync::compute(&self.device, command, &[image]);
        }
        for level in (0..LEVELS).rev() {
            let uniform = vk::DescriptorBufferInfo {
                buffer: camera.buffer,
                offset: camera.offset + level as u64 * camera.stride,
                range: 176,
            };
            self.estimate.bind(
                command,
                slot * LEVELS + level,
                self.sampler.handle,
                &[
                    self.pyramid[self.bank][level].view,
                    self.pyramid[self.bank ^ 1][level].view,
                    self.flow[(level + 1).min(LEVELS - 1)].view,
                    self.depth.view,
                ],
                &[self.flow[level].view, self.motion.view],
                Some(uniform),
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
            self.dispatch(command, &self.flow[level]);
            sync::compute(&self.device, command, &[&self.flow[level], &self.motion]);
        }
        self.bank ^= 1;
        Ok(())
    }

    fn images(&self) -> impl Iterator<Item = &Image> {
        [&self.color, &self.depth, &self.motion]
            .into_iter()
            .chain(self.pyramid.iter().flatten())
            .chain(&self.flow)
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
