use crate::{Device, Error, Preparation, Surface, surface::Image};
use ash::vk;
use std::{ops::Range, sync::Arc};
pub(crate) mod initial;
pub(crate) mod packed;
mod retained {
    //! A cached image-view handle owns its device, never a current Surface or Context.
    use super::{TextureView, TextureViewInfo, views::Publication};
    use crate::{Surface, WeakSurface};
    use ash::vk;
    use native_vk::graphics::{HeapDescriptor, RetainedDevice};
    use std::sync::Arc;

    #[derive(Clone)]
    pub(crate) struct RetainedView(pub(super) Arc<Physical>);

    pub(super) struct Physical {
        pub handle: vk::ImageView,
        pub info: TextureViewInfo,
        pub heap: [Option<HeapDescriptor>; 2],
        image: WeakSurface,
        device: RetainedDevice,
        // The original Image nominates this cell weakly; it nominates us weakly.
        _publication: Arc<Publication>,
    }

    impl RetainedView {
        pub(super) fn new(
            surface: &Surface,
            handle: vk::ImageView,
            info: TextureViewInfo,
            heap: [Option<HeapDescriptor>; 2],
            publication: Arc<Publication>,
        ) -> Self {
            Self(Arc::new(Physical {
                handle,
                info,
                heap,
                image: surface.downgrade(),
                device: surface.0.ctx.renderer.clone(),
                _publication: publication,
            }))
        }
        pub(crate) fn identity(&self) -> usize {
            Arc::as_ptr(&self.0) as usize
        }
        pub(crate) fn handle(&self) -> vk::ImageView {
            self.0.handle
        }
        /// A nomination only: the current invocation still owns the matched Surface.
        pub(crate) fn live(&self) -> bool {
            self.0.image.is_live()
        }
        pub(crate) fn matches(&self, view: &TextureView) -> bool {
            Arc::ptr_eq(&self.0, &view.0.physical.0) && self.0.image.matches(view.surface())
        }
        pub(crate) fn retained_bytes(&self) -> u64 {
            // Vulkan exposes no image-view allocation size. The reserve bounds
            // native handle overhead; shared descriptor heaps have their own budget.
            const NATIVE_VIEW_RESERVE: usize = 4096;
            (NATIVE_VIEW_RESERVE
                + std::mem::size_of::<Physical>()
                + std::mem::size_of::<Publication>()
                + self
                    .0
                    .heap
                    .iter()
                    .flatten()
                    .map(HeapDescriptor::metadata_bytes)
                    .sum::<usize>()) as u64
        }
    }

    impl Drop for Physical {
        fn drop(&mut self) {
            // Current submissions own their Surface independently through completion.
            // An idle view may outlive its original image but can no longer match.
            unsafe { self.device.device().destroy_image_view(self.handle, None) };
        }
    }
}
mod views;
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
}
impl TextureView {
    /// A physical operand retains no current resource or alias authority.
    pub(crate) fn retained(&self) -> RetainedView {
        self.0.physical.clone()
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
    pub fn handle_key(&self) -> (u64, u64) {
        use vk::Handle;
        (self.0.surface.identity(), self.0.handle.as_raw())
    }
    pub fn query_lod0(&self) -> [u32; 3] {
        let base = self.0.surface.0.info.extent;
        let level = self.0.info.levels.start;
        let mip = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
        let (w, h, d) = (mip(base[0]), mip(base[1]), mip(base[2]));
        let layers = self.0.info.layers.len() as u32;
        match self.0.info.kind {
            vk::ImageViewType::TYPE_1D => [w, 1, 1],
            vk::ImageViewType::TYPE_1D_ARRAY => [w, layers, 1],
            vk::ImageViewType::TYPE_2D | vk::ImageViewType::CUBE => [w, h, 1],
            vk::ImageViewType::TYPE_2D_ARRAY => [w, h, layers],
            vk::ImageViewType::CUBE_ARRAY => [w, h, layers / 6],
            vk::ImageViewType::TYPE_3D => [w, h, d],
            _ => [w, h, d],
        }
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

    pub fn compressed_attachment_scale(&self) -> Option<[u32; 2]> {
        let image = &self.surface().0;
        let color = vk::ImageAspectFlags::COLOR;
        if !image
            .info
            .flags
            .contains(vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE)
            || !self
                .info()
                .usage
                .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        {
            return None;
        }
        let (bytes, bw, bh) = block_geometry(image.format, color).ok()?;
        (block_geometry(self.info().format, color).ok() == Some((bytes, 1, 1))
            && (bw > 1 || bh > 1))
            .then_some([bw, bh])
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
        self.preparation.create_texture(info)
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
    /// Layout transitions for newly created images share the next queue submission.
    pub fn create_texture(&self, info: TextureInfo) -> Result<Surface, Error> {
        let ctx = self.context();
        let surface = ctx.allocate_required("texture-image", || Image::allocate(ctx, info))?;
        ctx.push_new_image(&surface);
        Ok(surface)
    }

    pub fn formatless_storage_view_supported(
        &self,
        format: vk::Format,
        read: bool,
        write: bool,
    ) -> Result<(), &'static str> {
        self.context()
            .renderer
            .formatless_storage_view_supported(format, read, write)
    }

    pub fn texture_view(
        &self,
        surface: &Surface,
        info: TextureViewInfo,
    ) -> Result<TextureView, Error> {
        views::prepare(self, surface, info)
    }
}

/// Exact shader pipeline stages supported by this device, strictly excluding
/// PFP stages (`DRAW_INDIRECT`, `INDEX_INPUT`, `CONDITIONAL_RENDERING`) so
/// image/shader barriers never trigger unnecessary RADV `PFP_SYNC_ME` stalls.
pub(crate) fn shader_stages(caps: &crate::GpuCaps) -> vk::PipelineStageFlags2 {
    use vk::PipelineStageFlags2 as P;
    let mut stages = P::VERTEX_SHADER | P::FRAGMENT_SHADER | P::COMPUTE_SHADER;
    if caps.core.geometry_shader != 0 {
        stages |= P::GEOMETRY_SHADER;
    }
    if caps.core.tessellation_shader != 0 {
        stages |= P::TESSELLATION_CONTROL_SHADER | P::TESSELLATION_EVALUATION_SHADER;
    }
    if caps.mesh_shader {
        stages |= P::MESH_SHADER_EXT;
    }
    if caps.task_shader {
        stages |= P::TASK_SHADER_EXT;
    }
    stages
}

/// All pipeline stages that can read or write a `vk::Image` (excluding PFP
/// buffer stages like `DRAW_INDIRECT`, `INDEX_INPUT`, `VERTEX_ATTRIBUTE_INPUT`).
pub(crate) fn image_all_stages(caps: &crate::GpuCaps) -> vk::PipelineStageFlags2 {
    use vk::PipelineStageFlags2 as P;
    shader_stages(caps)
        | P::COLOR_ATTACHMENT_OUTPUT
        | P::EARLY_FRAGMENT_TESTS
        | P::LATE_FRAGMENT_TESTS
        | P::ALL_TRANSFER
}

/// All write access flags that can dirty a `vk::Image`.
pub(crate) const IMAGE_WRITE_ACCESS: vk::AccessFlags2 = vk::AccessFlags2::from_raw(
    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE.as_raw()
        | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE.as_raw()
        | vk::AccessFlags2::SHADER_STORAGE_WRITE.as_raw()
        | vk::AccessFlags2::TRANSFER_WRITE.as_raw(),
);

impl Image {
    pub(crate) fn shader_read_release(&self) -> vk::ImageMemoryBarrier2<'static> {
        self.shader_read_release_exact(image_all_stages(&self.ctx.caps), IMAGE_WRITE_ACCESS)
    }

    pub(crate) fn shader_read_release_exact(
        &self,
        src_stages: vk::PipelineStageFlags2,
        src_access: vk::AccessFlags2,
    ) -> vk::ImageMemoryBarrier2<'static> {
        use vk::{AccessFlags2 as A, ImageLayout as L};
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
            .src_stage_mask(src_stages)
            .src_access_mask(src_access)
            .dst_stage_mask(shader_stages(&self.ctx.caps))
            .dst_access_mask(A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_READ)
    }

    pub(crate) fn full_range(&self) -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange::default()
            .aspect_mask(aspects(self.format))
            .level_count(self.info.levels)
            .layer_count(self.info.layers)
    }

    pub(crate) fn barrier_exact_info(
        &self,
        initial: bool,
        src_stages: vk::PipelineStageFlags2,
        src_access: vk::AccessFlags2,
        dst_stages: vk::PipelineStageFlags2,
        dst_access: vk::AccessFlags2,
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
            .src_stage_mask(if initial { P::NONE } else { src_stages })
            .src_access_mask(if initial { A::NONE } else { src_access })
            .dst_stage_mask(dst_stages)
            .dst_access_mask(dst_access)
    }

    pub(crate) fn barrier_exact(
        &self,
        cmd: vk::CommandBuffer,
        initial: bool,
        src_stages: vk::PipelineStageFlags2,
        src_access: vk::AccessFlags2,
        dst_stages: vk::PipelineStageFlags2,
        dst_access: vk::AccessFlags2,
    ) {
        let barrier = [self.barrier_exact_info(
            initial,
            src_stages,
            src_access,
            dst_stages,
            dst_access,
            self.full_range(),
        )];
        unsafe {
            self.ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&barrier),
            )
        }
    }

    pub(crate) fn barrier(
        &self,
        cmd: vk::CommandBuffer,
        initial: bool,
        dst: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) {
        self.barrier_range(cmd, initial, dst, access, self.full_range());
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
        self.barrier_exact_info(
            initial,
            image_all_stages(&self.ctx.caps),
            IMAGE_WRITE_ACCESS,
            dst,
            access,
            range,
        )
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
