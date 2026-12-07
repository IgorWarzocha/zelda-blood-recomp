use crate::{
    Error,
    allocation::{self, Span},
    context::Context,
};
use ash::vk;
use std::sync::{Arc, Mutex, atomic::Ordering};

use crate::texture::initial::Initial;

pub(crate) const INLINE_SEED: u64 = u64::MAX - 1;

pub(crate) enum PendingSeed {
    Initial,
    Transfer(u64),
}

#[derive(Clone, Copy, Debug)]
pub enum ColourFormat {
    Rgba8,
    B10G11R11,
}
impl ColourFormat {
    fn native(self) -> vk::Format {
        match self {
            Self::Rgba8 => vk::Format::R8G8B8A8_UNORM,
            Self::B10G11R11 => vk::Format::B10G11R11_UFLOAT_PACK32,
        }
    }
}

#[derive(Clone)]
pub struct Surface(pub(crate) Arc<Image>);
#[derive(Clone)]
pub struct WeakSurface(std::sync::Weak<Image>);
impl PartialEq for WeakSurface {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}
impl WeakSurface {
    pub fn matches(&self, surface: &Surface) -> bool {
        self.0.as_ptr() == Arc::as_ptr(&surface.0)
    }
    pub fn upgrade(&self) -> Option<Surface> {
        self.0.upgrade().map(Surface)
    }
    pub fn is_live(&self) -> bool {
        self.0.strong_count() != 0
    }
}
impl Surface {
    pub fn downgrade(&self) -> WeakSurface {
        WeakSurface(Arc::downgrade(&self.0))
    }
    /// Bytes bound to the optimal image, excluding auxiliary buffers and driver overhead.
    pub fn allocation_bytes(&self) -> u64 {
        self.0.allocation_bytes
    }
    /// Content writer accepted on this device's queue, not physical completion or full coverage.
    pub fn last_write_value(&self) -> Option<u64> {
        std::num::NonZeroU64::new(self.0.writer.load(std::sync::atomic::Ordering::Acquire))
            .map(|v| v.get())
    }

    /// The image has an accepted writer or a real private initializer. An
    /// inline initializer must execute before the first physical consumer.
    /// Neither its presence nor a writer value is a completion receipt.
    pub fn has_contents(&self) -> bool {
        self.0.seed.load(Ordering::Acquire) != 0 || self.last_write_value().is_some()
    }

    pub(crate) fn pending_seed(&self) -> Option<PendingSeed> {
        match self.0.seed.load(Ordering::Acquire) {
            0 | u64::MAX => None,
            INLINE_SEED => Some(PendingSeed::Initial),
            value => Some(PendingSeed::Transfer(value)),
        }
    }

    pub(crate) fn arm_initial(&self, initial: Initial) {
        debug_assert_eq!(self.0.seed.load(Ordering::Relaxed), 0);
        let mut slot = self.0.initial.lock().unwrap();
        debug_assert!(slot.is_none());
        *slot = Some(initial);
        self.0.seed.store(INLINE_SEED, Ordering::Release);
        self.0.ctx.push_direct_seed(self);
    }

    pub(crate) fn initial_command(&self) -> vk::CommandBuffer {
        self.0.initial.lock().unwrap().as_ref().unwrap().command()
    }

    pub(crate) fn take_initial(&self) -> Initial {
        self.0.initial.lock().unwrap().take().unwrap()
    }
}
pub(crate) struct Image {
    pub(crate) plans: crate::execute::plan::lifetime::Links,
    pub(crate) views: crate::texture::Views,
    pub astc: Option<crate::astc::Format>,
    pub(crate) storage_seed: bool,
    pub encoded: std::sync::OnceLock<crate::astc::Plane>,
    pub ctx: Arc<Context>,
    pub handle: vk::Image,
    _memory: allocation::Memory,
    allocation_bytes: u64,
    pub extent: vk::Extent3D,
    pub format: vk::Format,
    pub bytes: u64,
    pub info: crate::TextureInfo,
    pub writer: std::sync::atomic::AtomicU64,
    pub seed: std::sync::atomic::AtomicU64,
    initial: Mutex<Option<Initial>>,
}

impl Image {
    pub fn new(
        ctx: &Arc<Context>,
        width: u32,
        height: u32,
        format: ColourFormat,
    ) -> Result<Surface, Error> {
        let usage = vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        Self::allocate(
            ctx,
            crate::TextureInfo {
                format: format.native(),
                kind: vk::ImageType::TYPE_2D,
                extent: [width, height, 1],
                levels: 1,
                layers: 1,
                samples: 1,
                usage,
                flags: vk::ImageCreateFlags::empty(),
            },
        )
    }
    #[track_caller]
    pub(crate) fn allocate(ctx: &Arc<Context>, desc: crate::TextureInfo) -> Result<Surface, Error> {
        Self::allocate_for_use(ctx, desc, false)
    }

    #[track_caller]
    pub(crate) fn allocate_initial(
        ctx: &Arc<Context>,
        desc: crate::TextureInfo,
    ) -> Result<Surface, Error> {
        Self::allocate_for_use(ctx, desc, true)
    }

    #[track_caller]
    fn allocate_for_use(
        ctx: &Arc<Context>,
        mut desc: crate::TextureInfo,
        initial: bool,
    ) -> Result<Surface, Error> {
        let [width, height, depth] = desc.extent;
        let tiling = vk::ImageTiling::OPTIMAL;
        let mut astc = crate::astc::Format::emulated_for(
            desc.format,
            ctx.caps.core.texture_compression_astc_ldr != 0,
            ctx.caps.core.texture_compression_bc != 0
                && !desc.usage.intersects(
                    vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::COLOR_ATTACHMENT,
                ),
        );
        let mut format = astc.map_or(desc.format, |f| f.decoded());
        if astc.is_some()
            && (desc.samples != 1
                || !(vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST)
                    .contains(desc.usage))
        {
            return Err(Error::Invalid("decoded ASTC texture usage"));
        }
        let samples = vk::SampleCountFlags::from_raw(desc.samples);
        if desc.samples.count_ones() != 1
            || desc.extent.contains(&0)
            || desc.layers == 0
            || desc.levels == 0
            || desc.levels > 32 - desc.extent.into_iter().max().unwrap().leading_zeros()
        {
            return Err(Error::Invalid("texture geometry"));
        }
        let block_views = astc.is_none()
            && (vk::Format::BC1_RGB_UNORM_BLOCK.as_raw()..=vk::Format::BC7_SRGB_BLOCK.as_raw())
                .contains(&format.as_raw())
            && desc.flags.contains(vk::ImageCreateFlags::MUTABLE_FORMAT);
        let mut formats = Vec::new();
        if block_views {
            // NVN draws integer texels containing compressed bits directly into the BC image.
            let small = matches!(
                format,
                vk::Format::BC1_RGB_UNORM_BLOCK
                    | vk::Format::BC1_RGB_SRGB_BLOCK
                    | vk::Format::BC1_RGBA_UNORM_BLOCK
                    | vk::Format::BC1_RGBA_SRGB_BLOCK
                    | vk::Format::BC4_UNORM_BLOCK
                    | vk::Format::BC4_SNORM_BLOCK
            );
            let integer = if small {
                vk::Format::R16G16B16A16_UINT
            } else {
                vk::Format::R32G32B32A32_UINT
            };
            formats = native_vk::graphics::compatible_texture_view_formats(format);
            formats.push(format);
            formats.extend(native_vk::graphics::compatible_texture_view_formats(
                integer,
            ));
            formats.push(integer);
            formats.sort_unstable_by_key(|f| f.as_raw());
            formats.dedup();
            desc.flags |= vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE
                | vk::ImageCreateFlags::EXTENDED_USAGE;
            desc.usage |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
        }
        let mut flags = desc.flags;
        let mut usage = desc.usage;
        let mut limits = None;
        if astc.is_some_and(|f| f.is_bc7()) {
            let candidate = [vk::Format::BC7_UNORM_BLOCK, vk::Format::BC7_SRGB_BLOCK];
            let mut bc7_list = vk::ImageFormatListCreateInfo::default().view_formats(&candidate);
            let mut query = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(desc.kind)
                .tiling(tiling)
                .usage(usage)
                .flags(flags);
            if flags.contains(vk::ImageCreateFlags::MUTABLE_FORMAT) {
                query = query.push_next(&mut bc7_list);
            }
            let mut properties = vk::ImageFormatProperties2::default();
            match unsafe {
                ctx.instance.get_physical_device_image_format_properties2(
                    ctx.physical,
                    &query,
                    &mut properties,
                )
            } {
                Ok(()) if fits(desc, samples, properties.image_format_properties) => {
                    limits = Some(properties.image_format_properties);
                    if flags.contains(vk::ImageCreateFlags::MUTABLE_FORMAT) {
                        formats.extend(candidate);
                    }
                }
                Ok(()) | Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED) => {
                    astc = astc.map(|f| f.with_bc7(false));
                    format = astc.unwrap().decoded();
                }
                Err(error) => return Err(error.into()),
            }
        }
        let mut storage_seed = false;
        if initial
            && limits.is_none()
            && let Some(astc) = astc
            && crate::astc::direct::eligible(ctx, desc, astc)
        {
            let candidate = [format, crate::astc::direct::STORAGE_FORMAT];
            let mut list = vk::ImageFormatListCreateInfo::default().view_formats(&candidate);
            let private_flags =
                flags | vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE;
            let private_usage = usage | vk::ImageUsageFlags::STORAGE;
            let query = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(desc.kind)
                .tiling(tiling)
                .usage(private_usage)
                .flags(private_flags)
                .push_next(&mut list);
            let mut properties = vk::ImageFormatProperties2::default();
            match unsafe {
                ctx.instance.get_physical_device_image_format_properties2(
                    ctx.physical,
                    &query,
                    &mut properties,
                )
            } {
                Ok(()) if fits(desc, samples, properties.image_format_properties) => {
                    limits = Some(properties.image_format_properties);
                    storage_seed = true;
                    flags = private_flags;
                    usage = private_usage;
                    formats.extend(candidate);
                }
                Ok(()) | Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED) => {
                    crate::astc::direct::decline("image-format");
                }
                Err(error) => return Err(error.into()),
            }
        }
        if limits.is_none() {
            let mut query_list = vk::ImageFormatListCreateInfo::default().view_formats(&formats);
            let mut query = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(desc.kind)
                .tiling(tiling)
                .usage(desc.usage)
                .flags(desc.flags);
            if !formats.is_empty() {
                query = query.push_next(&mut query_list);
            }
            let mut properties = vk::ImageFormatProperties2::default();
            unsafe {
                ctx.instance.get_physical_device_image_format_properties2(
                    ctx.physical,
                    &query,
                    &mut properties,
                )
            }?;
            if !fits(desc, samples, properties.image_format_properties) {
                return Err(Error::Invalid("unsupported surface extent"));
            }
        }
        let extent = vk::Extent3D {
            width,
            height,
            depth,
        };
        let mut create_list = vk::ImageFormatListCreateInfo::default().view_formats(&formats);
        let mut info = vk::ImageCreateInfo::default()
            .image_type(desc.kind)
            .format(format)
            .flags(flags)
            .tiling(tiling)
            .extent(extent)
            .mip_levels(desc.levels)
            .array_layers(desc.layers)
            .samples(samples)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        if !formats.is_empty() {
            info = info.push_next(&mut create_list);
        }
        let handle = unsafe { ctx.vk.create_image(&info, None) }?;
        let request = allocation::Request::image(ctx, handle);
        let bytes = request.requirements.size;
        let memory = match allocation::allocate(
            ctx,
            request,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
            std::panic::Location::caller(),
        ) {
            Ok(memory) => memory,
            Err(e) => {
                unsafe { ctx.vk.destroy_image(handle, None) };
                return Err(e);
            }
        };
        Ok(Surface(Arc::new(Self {
            plans: Default::default(),
            views: Default::default(),
            ctx: ctx.clone(),
            handle,
            _memory: memory,
            allocation_bytes: bytes,
            extent,
            astc,
            storage_seed,
            encoded: Default::default(),
            format,
            info: desc,
            writer: 0.into(),
            seed: 0.into(),
            initial: Default::default(),
            bytes: if desc.samples == 1
                && desc.layers == 1
                && desc.levels == 1
                && matches!(
                    desc.format,
                    vk::Format::R8G8B8A8_UNORM | vk::Format::B10G11R11_UFLOAT_PACK32
                ) {
                u64::from(width) * u64::from(height) * u64::from(depth) * 4
            } else {
                0
            },
        })))
    }
}

fn fits(
    desc: crate::TextureInfo,
    samples: vk::SampleCountFlags,
    limits: vk::ImageFormatProperties,
) -> bool {
    let [w, h, d] = desc.extent;
    w <= limits.max_extent.width
        && h <= limits.max_extent.height
        && d <= limits.max_extent.depth
        && desc.levels <= limits.max_mip_levels
        && desc.layers <= limits.max_array_layers
        && limits.sample_counts.contains(samples)
}
impl Drop for Image {
    fn drop(&mut self) {
        // An image with no selected consumer can still retain an unsubmitted
        // initializer. Give its command slot back before destroying the image.
        self.initial.get_mut().unwrap().take();
        unsafe {
            self.ctx.vk.destroy_image(self.handle, None);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transfer {
    Initialise,
    Write,
    Read,
}

#[derive(Clone)]
pub(crate) struct ImageCopy {
    pub surface: Surface,
    pub buffer: Span,
    pub transfer: Transfer,
}
impl ImageCopy {
    pub fn record(&self, cmd: vk::CommandBuffer, previous: Option<Transfer>) {
        let image = &self.surface.0;
        let ctx = &image.ctx;
        let transfer = vk::PipelineStageFlags2::ALL_TRANSFER;
        let read = vk::AccessFlags2::TRANSFER_READ;
        let write = vk::AccessFlags2::TRANSFER_WRITE;
        let layout = vk::ImageLayout::GENERAL;
        let first = self.transfer == Transfer::Initialise;
        let to_buffer = self.transfer == Transfer::Read;
        if !to_buffer || previous != Some(Transfer::Read) {
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let barrier = [vk::ImageMemoryBarrier2::default()
                .image(image.handle)
                .subresource_range(range)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .old_layout(if first {
                    vk::ImageLayout::UNDEFINED
                } else {
                    layout
                })
                .new_layout(layout)
                .src_stage_mask(if first {
                    vk::PipelineStageFlags2::NONE
                } else {
                    vk::PipelineStageFlags2::ALL_COMMANDS
                })
                .src_access_mask(if first {
                    vk::AccessFlags2::NONE
                } else {
                    vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
                })
                .dst_stage_mask(transfer)
                .dst_access_mask(if to_buffer { read } else { write })];
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&barrier),
                )
            }
        }
        let region = [vk::BufferImageCopy::default()
            .buffer_offset(self.buffer.offset)
            .image_extent(image.extent)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )];
        unsafe {
            if to_buffer {
                ctx.vk.cmd_copy_image_to_buffer(
                    cmd,
                    image.handle,
                    layout,
                    self.buffer.buffer.handle,
                    &region,
                )
            } else {
                ctx.vk.cmd_copy_buffer_to_image(
                    cmd,
                    self.buffer.buffer.handle,
                    image.handle,
                    layout,
                    &region,
                )
            }
        }
    }
}
