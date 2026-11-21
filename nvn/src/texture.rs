use crate::{
    Device, Error, Preparation, Surface, allocation::Buffer, commands::Op, surface::Image,
};
use ash::vk;
use std::{
    ops::Range,
    sync::{Arc, OnceLock},
};
mod effects;
pub use effects::TextureEffects;

#[derive(Clone, Copy)]
pub struct TextureInfo {
    pub format: vk::Format,
    pub kind: vk::ImageType,
    pub extent: [u32; 3],
    pub levels: u32,
    pub layers: u32,
    pub samples: u32,
    pub usage: vk::ImageUsageFlags,
    pub flags: vk::ImageCreateFlags,
}
#[derive(Clone, Debug)]
pub struct TextureViewInfo {
    pub format: vk::Format,
    pub kind: vk::ImageViewType,
    pub aspects: vk::ImageAspectFlags,
    pub levels: Range<u32>,
    pub layers: Range<u32>,
    pub swizzle: [vk::ComponentSwizzle; 4],
    pub usage: vk::ImageUsageFlags,
}
#[derive(Clone)]
pub struct TextureView(pub(crate) Arc<View>);
pub(crate) struct View {
    pub surface: Surface,
    pub handle: vk::ImageView,
    pub info: TextureViewInfo,
    pub heap: [Option<native_vk::graphics::HeapDescriptor>; 2],
    pub heap_singletons: [OnceLock<native_vk::graphics::GraphicsHeapBindingArray>; 2],
    effects: [OnceLock<Arc<TextureEffects>>; 2],
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe { self.surface.0.ctx.vk.destroy_image_view(self.handle, None) }
    }
}
impl TextureView {
    pub fn same_view(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn info(&self) -> &TextureViewInfo {
        &self.0.info
    }
    pub fn surface(&self) -> &Surface {
        &self.0.surface
    }
}
pub struct TextureUpload<'a> {
    pub level: u32,
    pub layer: u32,
    pub extent: [u32; 3],
    pub aspects: vk::ImageAspectFlags,
    pub bytes: &'a [u8],
}

pub(crate) fn aspects(f: vk::Format) -> vk::ImageAspectFlags {
    use vk::Format as F;
    match f {
        F::D16_UNORM | F::D32_SFLOAT | F::X8_D24_UNORM_PACK32 => vk::ImageAspectFlags::DEPTH,
        F::S8_UINT => vk::ImageAspectFlags::STENCIL,
        F::D16_UNORM_S8_UINT | F::D24_UNORM_S8_UINT | F::D32_SFLOAT_S8_UINT => {
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
        }
        _ => vk::ImageAspectFlags::COLOR,
    }
}

impl Device {
    /// Layout transitions for newly created images share the next queue submission.
    pub fn create_texture(&mut self, info: TextureInfo) -> Result<Surface, Error> {
        let surface = Image::allocate(self.context(), info)?;
        self.new_images.push(Arc::downgrade(&surface.0));
        Ok(surface)
    }
    pub fn texture_view(
        &self,
        surface: &Surface,
        info: TextureViewInfo,
    ) -> Result<TextureView, Error> {
        self.preparation.texture_view(surface, info)
    }
}

impl Preparation {
    pub fn texture_view(
        &self,
        surface: &Surface,
        info: TextureViewInfo,
    ) -> Result<TextureView, Error> {
        let image = &surface.0;
        if !Arc::ptr_eq(self.context(), &image.ctx) {
            return Err(Error::WrongDevice);
        }
        let layer_limit = if image.info.kind == vk::ImageType::TYPE_3D
            && info.kind != vk::ImageViewType::TYPE_3D
        {
            image
                .extent
                .depth
                .checked_shr(info.levels.start)
                .unwrap_or(0)
                .max(1)
        } else {
            image.info.layers
        };
        if info.levels.is_empty()
            || info.levels.end > image.info.levels
            || info.layers.is_empty()
            || info.layers.end > layer_limit
            || info.aspects.is_empty()
            || !aspects(image.format).contains(info.aspects)
        {
            return Err(Error::Invalid("image view subresource range"));
        }
        let [r, g, b, a] = info.swizzle;
        let format = if image.astc.is_some() {
            if info.format != image.info.format || info.usage != vk::ImageUsageFlags::SAMPLED {
                return Err(Error::Invalid("incompatible decoded ASTC view"));
            }
            image.format
        } else {
            info.format
        };
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(info.aspects)
            .base_mip_level(info.levels.start)
            .level_count(info.levels.end - info.levels.start)
            .base_array_layer(info.layers.start)
            .layer_count(info.layers.end - info.layers.start);
        if info.usage.is_empty() || !image.info.usage.contains(info.usage) {
            return Err(Error::Loader(format!(
                "view usage outside image usage: image={:?} {:?} {:?} samples={} extent={:?} view={:?} {:?} {:?} levels={:?} layers={:?}",
                image.info.format,
                image.info.kind,
                image.info.usage,
                image.info.samples,
                image.extent,
                info.format,
                info.kind,
                info.usage,
                info.levels,
                info.layers
            )));
        }
        let mut usage = vk::ImageViewUsageCreateInfo::default().usage(info.usage);
        let create = vk::ImageViewCreateInfo::default()
            .push_next(&mut usage)
            .image(image.handle)
            .view_type(info.kind)
            .format(format)
            .components(vk::ComponentMapping { r, g, b, a })
            .subresource_range(range);
        let heap = crate::descriptor::image_heap_descriptors(&image.ctx, &create, info.usage)?;
        let handle = unsafe { image.ctx.vk.create_image_view(&create, None) }?;
        Ok(TextureView(Arc::new(View {
            surface: surface.clone(),
            handle,
            info,
            heap,
            effects: Default::default(),
            heap_singletons: Default::default(),
        })))
    }
}

impl Device {
    pub fn upload_texture(
        &mut self,
        target: &Surface,
        uploads: &[TextureUpload<'_>],
    ) -> Result<crate::Submission, Error> {
        let image = &target.0;
        if image.astc.is_some() {
            let regions = uploads
                .iter()
                .map(|u| crate::TextureRegionUpload {
                    region: crate::TextureRegion {
                        level: u.level,
                        layer: u.layer,
                        aspects: u.aspects,
                        offset: [0; 3],
                        extent: u.extent,
                    },
                    bytes: u.bytes,
                })
                .collect::<Vec<_>>();
            let list = self.compile(|r| r.decode_initial_astc_upload(target, &regions))?;
            return self.submit(&[list]);
        }
        if !Arc::ptr_eq(self.context(), &image.ctx) {
            return Err(Error::WrongDevice);
        }
        if uploads.is_empty()
            || image.info.samples != 1
            || !image.info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Invalid("texture upload usage"));
        }
        let mut regions = Vec::with_capacity(uploads.len());
        let mut chunks = Vec::with_capacity(uploads.len());
        let mut seen = std::collections::HashSet::new();
        let mut bytes = 0u64;
        for u in uploads {
            if u.level >= image.info.levels
                || u.layer >= image.info.layers
                || u.aspects.as_raw().count_ones() != 1
                || !aspects(image.format).contains(u.aspects)
                || !seen.insert((u.level, u.layer, u.aspects))
            {
                return Err(Error::Invalid("texture upload subresource"));
            }
            let extent = image.info.extent.map(|n| (n >> u.level).max(1));
            if u.extent != extent {
                return Err(Error::Invalid("upload requires one complete subresource"));
            }
            let needed = payload_size(image.format, u.aspects, extent)?;
            if needed != u.bytes.len() as u64 {
                return Err(Error::Invalid("texture payload length"));
            }
            let offset = bytes
                .checked_add(15)
                .ok_or(Error::Invalid("upload overflow"))?
                & !15;
            bytes = offset
                .checked_add(needed)
                .ok_or(Error::Invalid("upload overflow"))?;
            regions.push(
                vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_extent(vk::Extent3D {
                        width: extent[0],
                        height: extent[1],
                        depth: extent[2],
                    })
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(u.aspects)
                            .mip_level(u.level)
                            .base_array_layer(u.layer)
                            .layer_count(1),
                    ),
            );
            chunks.push((offset, u.bytes));
        }
        let buffer = Buffer::upload_chunks(self.context(), bytes, &chunks)?;
        let work = self.compile(|r| {
            r.ops.push(Op::UploadImage(Upload {
                target: target.clone(),
                source: crate::allocation::Span {
                    buffer,
                    offset: 0,
                    len: bytes,
                },
                regions,
            }));
            Ok(())
        })?;
        self.submit(&[work])
    }
}

pub(crate) struct Upload {
    pub target: Surface,
    pub source: crate::allocation::Span,
    pub regions: Vec<vk::BufferImageCopy>,
}
impl Upload {
    pub fn record(&self, cmd: vk::CommandBuffer) {
        let image = &self.target.0;
        image.barrier(
            cmd,
            false,
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_WRITE,
        );
        unsafe {
            image.ctx.vk.cmd_copy_buffer_to_image(
                cmd,
                self.source.buffer.handle,
                image.handle,
                vk::ImageLayout::GENERAL,
                &self.regions,
            )
        }
    }
}

impl Image {
    pub(crate) fn shader_read_release(&self) -> vk::ImageMemoryBarrier2<'static> {
        use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
        vk::ImageMemoryBarrier2::default()
            .image(self.handle)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(aspects(self.format))
                    .level_count(self.info.levels)
                    .layer_count(self.info.layers),
            )
            .old_layout(L::GENERAL)
            .new_layout(L::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .src_stage_mask(P::ALL_COMMANDS)
            .src_access_mask(A::MEMORY_WRITE)
            .dst_stage_mask(P::ALL_GRAPHICS | P::COMPUTE_SHADER)
            .dst_access_mask(A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ)
    }

    pub(crate) fn barrier(
        &self,
        cmd: vk::CommandBuffer,
        initial: bool,
        dst: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) {
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(aspects(self.format))
            .level_count(self.info.levels)
            .layer_count(self.info.layers);
        self.barrier_range(cmd, initial, dst, access, range);
    }
    pub(crate) fn barrier_range(
        &self,
        cmd: vk::CommandBuffer,
        initial: bool,
        dst: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
        range: vk::ImageSubresourceRange,
    ) {
        use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
        let barrier = [vk::ImageMemoryBarrier2::default()
            .image(self.handle)
            .subresource_range(range)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .old_layout(if initial { L::UNDEFINED } else { L::GENERAL })
            .new_layout(L::GENERAL)
            .src_stage_mask(if initial { P::NONE } else { P::ALL_COMMANDS })
            .src_access_mask(if initial {
                A::NONE
            } else {
                A::MEMORY_WRITE | A::MEMORY_READ
            })
            .dst_stage_mask(dst)
            .dst_access_mask(access)];
        unsafe {
            self.ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&barrier),
            )
        }
    }
}
fn payload_size(
    f: vk::Format,
    aspect: vk::ImageAspectFlags,
    extent: [u32; 3],
) -> Result<u64, Error> {
    let (block, w, h) = block_geometry(f, aspect)?;
    u64::from(extent[0].div_ceil(w))
        .checked_mul(extent[1].div_ceil(h).into())
        .and_then(|n| n.checked_mul(extent[2].into()))
        .and_then(|n| n.checked_mul(block))
        .ok_or(Error::Invalid("texture payload overflow"))
}
pub(crate) fn block_geometry(
    f: vk::Format,
    aspect: vk::ImageAspectFlags,
) -> Result<(u64, u32, u32), Error> {
    use vk::Format as F;
    let n = f.as_raw();
    Ok(if aspect == vk::ImageAspectFlags::STENCIL {
        (1, 1, 1)
    } else {
        match n {
            2..=8 | 70..=76 | 16..=22 | 124 => (2, 1, 1),
            9..=15 => (1, 1, 1),
            37..=69 | 77..=83 | 98..=100 | 122..=123 | 125..=126 | 129..=130 => (4, 1, 1),
            91..=97 | 101..=103 => (8, 1, 1),
            107..=109 => (16, 1, 1),
            131..=134 | 139..=140 => (8, 4, 4),
            135..=138 | 141..=146 => (16, 4, 4),
            157..=184 => {
                let b = crate::guest_layout::block_geometry(0x79 + ((n - 157) / 2) as u32)
                    .map_err(|_| Error::Invalid("ASTC block"))?;
                (16, b.width, b.height)
            }
            _ if f == F::A4B4G4R4_UNORM_PACK16 => (2, 1, 1),
            _ => return Err(Error::Invalid("unsupported Vulkan payload format")),
        }
    })
}
