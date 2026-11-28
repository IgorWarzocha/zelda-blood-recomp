use crate::{Device, Error, Preparation, Surface, surface::Image};
use ash::vk;
use std::{
    ops::Range,
    sync::{Arc, OnceLock},
};
mod effects;
pub(crate) mod initial;
pub(crate) mod packed;
mod retained;
mod views;
pub use effects::{TextureEffectRows, TextureEffects};
pub(crate) use retained::RetainedView;
pub(crate) use views::Views;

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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    // Destroy an unretained view before its last current image owner.
    physical: RetainedView,
    pub surface: Surface,
    pub handle: vk::ImageView,
    pub info: TextureViewInfo,
    pub heap: [Option<native_vk::graphics::HeapDescriptor>; 2],
    pub heap_singletons: [OnceLock<native_vk::graphics::GraphicsHeapBindingArray>; 2],
    effects: [OnceLock<Arc<TextureEffects>>; 2],
}
impl TextureView {
    /// A physical operand retains no current resource or alias authority.
    pub(crate) fn retained(&self) -> RetainedView {
        self.0.physical.clone()
    }
    /// Cumulative native-view requests, builds, loans, failures and pruned nominations.
    pub fn retention_totals() -> [u64; 5] {
        views::totals()
    }
    pub fn same_view(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn info(&self) -> &TextureViewInfo {
        &self.0.info
    }
    pub fn surface(&self) -> &Surface {
        &self.0.surface
    }
    pub fn is_identity_color_attachment(&self) -> bool {
        let info = self.info();
        let image = &self.surface().0;
        info.aspects == vk::ImageAspectFlags::COLOR
            && info.usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            && info.swizzle == [vk::ComponentSwizzle::IDENTITY; 4]
            && info.format == image.format
            && image.astc.is_none()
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
        let ctx = self.context();
        let surface = ctx.allocate_required("texture-image", || Image::allocate(ctx, info))?;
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
        views::prepare(self, surface, info)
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
        let barrier = [self.barrier_info(initial, dst, access, range)];
        unsafe {
            self.ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&barrier),
            )
        }
    }

    pub(crate) fn barrier_info(
        &self,
        initial: bool,
        dst: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
        range: vk::ImageSubresourceRange,
    ) -> vk::ImageMemoryBarrier2<'static> {
        use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
        vk::ImageMemoryBarrier2::default()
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
            .dst_access_mask(access)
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
