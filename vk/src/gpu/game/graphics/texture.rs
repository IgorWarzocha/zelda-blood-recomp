mod copy;
pub(super) mod sampler;
mod transfer;
mod view;
use super::super::GameRenderer;
use super::{TextureSpec, TextureView};
use crate::Error;
use ash::vk;

pub(in super::super) struct Texture {
    pub handle: vk::Image,
    pub memory: vk::DeviceMemory,
    pub allocation_bytes: u64,
    allocation_total: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub format: vk::Format,
    pub extent: vk::Extent3D,
    pub levels: u32,
    pub layers: u32,
    pub aspect: vk::ImageAspectFlags,
    pub usage: vk::ImageUsageFlags,
    pub initialized: Vec<vk::ImageAspectFlags>,
    pub generation: u64,
    pub samples: vk::SampleCountFlags,
    pub view_formats: Vec<vk::Format>,
    pub kind: vk::ImageType,
    pub cube: bool,
    pub attachment_slices: bool,
}
pub(super) struct View {
    pub handle: vk::ImageView,
    pub image: u64,
    pub format: vk::Format,
    pub aspect: vk::ImageAspectFlags,
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
    pub usage: vk::ImageUsageFlags,
    /// base_layer addresses a Z slice, not a Vulkan array layer.
    pub depth_slice: bool,
    pub heap: [Option<crate::gpu::descriptor_heap::Bytes>; 4],
}
impl Texture {
    pub(super) fn view_extent(&self, view: &View) -> vk::Extent3D {
        let (bw, bh) = if block_view_compatible(self.format, view.format) {
            let (w, h, _) = super::upload::block(self.format).unwrap();
            (w, h)
        } else {
            (1, 1)
        };
        vk::Extent3D {
            width: (self.extent.width >> view.base_level).max(1).div_ceil(bw),
            height: (self.extent.height >> view.base_level).max(1).div_ceil(bh),
            depth: (self.extent.depth >> view.base_level).max(1),
        }
    }

    pub(in super::super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_image(self.handle, None);
            device.free_memory(self.memory, None);
        }
        self.allocation_total
            .fetch_sub(self.allocation_bytes, std::sync::atomic::Ordering::AcqRel);
    }
    pub(super) fn initialized(&self, view: &View) -> bool {
        (view.base_layer..view.base_layer + view.layers).all(|layer| {
            let layer = if view.depth_slice { 0 } else { layer };
            (view.base_level..view.base_level + view.levels).all(|level| {
                self.initialized[(layer * self.levels + level) as usize].contains(view.aspect)
            })
        })
    }
}
pub(super) fn aspect(format: vk::Format) -> vk::ImageAspectFlags {
    match format {
        vk::Format::D16_UNORM | vk::Format::X8_D24_UNORM_PACK32 | vk::Format::D32_SFLOAT => {
            vk::ImageAspectFlags::DEPTH
        }
        vk::Format::S8_UINT => vk::ImageAspectFlags::STENCIL,
        vk::Format::D16_UNORM_S8_UINT
        | vk::Format::D24_UNORM_S8_UINT
        | vk::Format::D32_SFLOAT_S8_UINT => {
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
        }
        _ => vk::ImageAspectFlags::COLOR,
    }
}

fn format_class(format: vk::Format) -> Option<u64> {
    match format.as_raw() {
        1 => Some(1),
        2..=8 => Some(2),
        9..=123 => super::vertex::format_size(format).ok(),
        124..=130 => Some(100 + format.as_raw() as u64),
        131..=184 => Some(1000 + (format.as_raw() as u64 - 131) / 2),
        _ => None,
    }
}

/// Formats that can natively reinterpret an uncompressed color allocation.
/// Provision these before its first use: a later NVN descriptor may select a
/// different numeric interpretation, and Vulkan's image format list is immutable.
pub fn compatible_texture_view_formats(format: vk::Format) -> Vec<vk::Format> {
    if !(1..=123).contains(&format.as_raw()) {
        return vec![format];
    }
    let class = format_class(format);
    (1..=123)
        .map(vk::Format::from_raw)
        .filter(|&candidate| class.is_some() && format_class(candidate) == class)
        .collect()
}

// Core Vulkan 1.1 block-texel views reinterpret bits, not decoded colors.
// Unlike ordinary mutable views, their compatibility is by block byte size.
fn block_view_compatible(base: vk::Format, view: vk::Format) -> bool {
    match (super::upload::block(base), super::upload::block(view)) {
        (Ok((bw, bh, bytes)), Ok((1, 1, view_bytes))) => (bw > 1 || bh > 1) && bytes == view_bytes,
        _ => false,
    }
}
impl GameRenderer {
    pub(in crate::gpu::game::graphics) fn note_texture_write(
        &mut self,
        id: u64,
    ) -> Result<(), Error> {
        let generation = self
            .graphics
            .texture_generation
            .checked_add(1)
            .ok_or(Error::Phase)?;
        let texture = self.graphics.images.get_mut(&id).ok_or(Error::Missing)?;
        texture.generation = generation;
        self.graphics.texture_generation = generation;
        Ok(())
    }

    /// Includes physically retained images already removed from the ID map.
    pub fn allocated_texture_bytes(&self) -> u64 {
        self.graphics
            .texture_allocated
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn texture_allocation_bytes(&self, id: u64) -> Result<u64, Error> {
        self.graphics
            .images
            .get(&id)
            .map(|image| image.allocation_bytes)
            .ok_or(Error::Missing)
    }

    /// Host recording identity, not physical completion or a pixel readback.
    pub fn texture_write_generation(&self, id: u64) -> Result<u64, Error> {
        self.graphics
            .images
            .get(&id)
            .map(|image| image.generation)
            .ok_or(Error::Missing)
    }

    /// Keep substantial VRAM residency without consuming the entire desktop.
    pub fn texture_cache_budget_bytes(&self) -> u64 {
        let local: u64 = self.adapter.memory.memory_heaps
            [..self.adapter.memory.memory_heap_count as usize]
            .iter()
            .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
            .map(|heap| heap.size)
            .sum();
        self.device_memory_sample()
            .map_or_else(|| {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("vk: live device memory budget unavailable; image allowance uses physical local heap minus 512 MiB reserve, not measured free memory"));
                local.saturating_sub(512 * 1024 * 1024)
            }, |[usage, budget, images]| {
                let other_allocations = usage.saturating_sub(images);
                budget.saturating_sub(other_allocations)
            })
    }

    pub fn create_texture(&mut self, id: u64, spec: &TextureSpec<'_>) -> Result<(), Error> {
        self.create_texture_samples(id, spec, 1)
    }

    pub fn create_texture_samples(
        &mut self,
        id: u64,
        spec: &TextureSpec<'_>,
        samples: u32,
    ) -> Result<(), Error> {
        let samples = super::super::native::sample_count(samples)?;
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.images.contains_key(&id) || self.graphics.views.contains_key(&id) {
            return Err(Error::Phase);
        }
        let e = spec.extent;
        if samples != vk::SampleCountFlags::TYPE_1
            && (spec.kind != vk::ImageType::TYPE_2D || spec.levels != 1)
        {
            return Err(Error::Unsupported);
        }
        let allowed_usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::STORAGE
            | vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        let mut failures = Vec::new();
        let mut first_error = None;
        macro_rules! reject {
            ($condition:expr, $error:expr, $predicate:literal) => {
                if $condition {
                    first_error.get_or_insert($error);
                    failures.push($predicate);
                }
            };
        }
        reject!(
            !allowed_usage.contains(spec.usage),
            Error::Unsupported,
            "usage subset of allowed image usage"
        );
        let class = format_class(spec.format);
        reject!(
            class.is_none(),
            Error::Unsupported,
            "base format has known compatibility class"
        );
        reject!(
            class.is_some_and(|class| {
                spec.view_formats.iter().any(|&f| {
                    format_class(f) != Some(class) && !block_view_compatible(spec.format, f)
                })
            }),
            Error::Unsupported,
            "every view format matches base class or compressed block byte size"
        );
        reject!(
            e.width == 0
                || e.height == 0
                || e.depth == 0
                || spec.levels == 0
                || spec.layers == 0
                || spec.usage.is_empty(),
            Error::Memory,
            "nonzero extent, levels, layers and usage"
        );
        reject!(
            spec.levels > 32 - e.width.max(e.height).max(e.depth).leading_zeros(),
            Error::Memory,
            "mip levels fit maximum extent dimension"
        );
        let subresources = usize::try_from(u64::from(spec.levels) * u64::from(spec.layers));
        reject!(
            subresources.is_err(),
            Error::Memory,
            "subresource count fits usize"
        );
        reject!(
            !matches!(
                spec.kind,
                vk::ImageType::TYPE_1D | vk::ImageType::TYPE_2D | vk::ImageType::TYPE_3D
            ),
            Error::Unsupported,
            "supported image dimensionality"
        );
        reject!(
            (spec.kind == vk::ImageType::TYPE_1D && (e.height != 1 || e.depth != 1))
                || (spec.kind == vk::ImageType::TYPE_2D && e.depth != 1)
                || (spec.kind == vk::ImageType::TYPE_3D && spec.layers != 1),
            Error::Unsupported,
            "extent and layers match image dimensionality"
        );
        let cube = spec.view_kind == vk::ImageViewType::CUBE
            || spec.view_kind == vk::ImageViewType::CUBE_ARRAY;
        reject!(
            cube && (e.width != e.height
                || spec.layers % 6 != 0
                || spec.kind != vk::ImageType::TYPE_2D),
            Error::Unsupported,
            "cube image is square 2D with layers divisible by six"
        );
        if let Some(error) = first_error {
            texture_failure(id, spec, "validate-image-spec", &failures);
            return Err(error);
        }
        let subresources = subresources.map_err(|_| Error::Memory)?;
        let mut flags = vk::ImageCreateFlags::empty();
        let block_views = spec
            .view_formats
            .iter()
            .any(|&f| block_view_compatible(spec.format, f));
        if block_views {
            flags |= vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE;
        }
        // Core Vulkan 1.1 attachment views of 3D images. Sampling/storage of
        // a 2D slice is a separate extension contract, not enabled by this.
        let attachment_slices = spec.kind == vk::ImageType::TYPE_3D
            && spec.usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT);
        if attachment_slices {
            let version = unsafe {
                self.loaded
                    .instance()
                    .get_physical_device_properties(self.adapter.physical)
            }
            .api_version;
            if version < vk::API_VERSION_1_1 {
                texture_failure(id, spec, "3d-attachment-slices-require-vulkan-1.1", &[]);
                eprintln!("vk.texture_failure api_version={version:#x}");
                return Err(Error::Unsupported);
            }
            flags |= vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE;
        }
        if cube {
            flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
        }
        if !spec.view_formats.is_empty() || samples != vk::SampleCountFlags::TYPE_1 {
            flags |= vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE;
        }
        let mut usage =
            spec.usage | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
        if self.logical.attachment_feedback
            && !block_views
            && usage.contains(vk::ImageUsageFlags::SAMPLED)
            && usage.intersects(
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
            )
        {
            usage |= vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT;
        }
        let supported = unsafe {
            self.loaded
                .instance()
                .get_physical_device_image_format_properties(
                    self.adapter.physical,
                    spec.format,
                    spec.kind,
                    vk::ImageTiling::OPTIMAL,
                    usage,
                    flags,
                )
        }
        .map_err(|error| {
            texture_failure(id, spec, "get_physical_device_image_format_properties", &[]);
            eprintln!(
                "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
            );
            Error::Unsupported
        })?;
        if !supported.sample_counts.contains(samples)
            || e.width > supported.max_extent.width
            || e.height > supported.max_extent.height
            || e.depth > supported.max_extent.depth
            || spec.levels > supported.max_mip_levels
            || spec.layers > supported.max_array_layers
        {
            texture_failure(id, spec, "device-image-format-limits", &[]);
            eprintln!(
                "vk.texture_failure supported={supported:?} effective_usage={usage:?} flags={flags:?}"
            );
            return Err(Error::Unsupported);
        }
        let mut formats = spec.view_formats.to_vec();
        if samples != vk::SampleCountFlags::TYPE_1
            && aspect(spec.format) == vk::ImageAspectFlags::COLOR
        {
            formats.extend(compatible_texture_view_formats(spec.format));
            formats.sort_by_key(|f| f.as_raw());
            formats.dedup();
        }
        if !formats.contains(&spec.format) {
            formats.push(spec.format);
        }
        let mut list = vk::ImageFormatListCreateInfo::default().view_formats(&formats);
        let mut info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(spec.kind)
            .format(spec.format)
            .extent(e)
            .mip_levels(spec.levels)
            .array_layers(spec.layers)
            .samples(samples)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        if !spec.view_formats.is_empty() || samples != vk::SampleCountFlags::TYPE_1 {
            info = info.push_next(&mut list);
        }
        let device = &self.logical.device;
        let handle = unsafe { device.create_image(&info, None) }.map_err(|error| {
            texture_failure(id, spec, "create_image", &[]);
            eprintln!(
                "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
            );
            Error::Memory
        })?;
        let requirements = unsafe { device.get_image_memory_requirements(handle) };
        if requirements.size == 0 {
            texture_failure(id, spec, "driver-returned-zero-image-allocation", &[]);
            eprintln!("vk.texture_failure effective_usage={usage:?} flags={flags:?}");
            unsafe { device.destroy_image(handle, None) };
            return Err(Error::Unsupported);
        }
        if block_views {
            static REPORTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let bit = if spec.kind == vk::ImageType::TYPE_3D {
                2
            } else {
                1
            };
            if REPORTED.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
                eprintln!(
                    "vk: native compressed-block render views format={:?} kind={:?} extent={e:?} flags={flags:?} allocation_bytes={}",
                    spec.format, spec.kind, requirements.size
                );
            }
        }
        let memory = match super::super::super::memory::allocate(
            device,
            &self.adapter.memory,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        ) {
            Ok(memory) => memory,
            Err(error) => {
                texture_failure(id, spec, "allocate-image-memory", &[]);
                eprintln!("vk.texture_failure error={error:?} requirements={requirements:?}");
                unsafe { device.destroy_image(handle, None) };
                return Err(error);
            }
        };
        if let Err(error) = unsafe { device.bind_image_memory(handle, memory, 0) } {
            texture_failure(id, spec, "bind_image_memory", &[]);
            eprintln!("vk.texture_failure result={error:?} requirements={requirements:?}");
            unsafe {
                device.destroy_image(handle, None);
                device.free_memory(memory, None);
            }
            return Err(Error::Memory);
        }
        let image = Texture {
            handle,
            memory,
            allocation_bytes: requirements.size,
            allocation_total: self.graphics.texture_allocated.clone(),
            format: spec.format,
            extent: e,
            levels: spec.levels,
            layers: spec.layers,
            aspect: aspect(spec.format),
            usage,
            initialized: vec![vk::ImageAspectFlags::empty(); subresources],
            generation: 0,
            samples,
            view_formats: formats,
            kind: spec.kind,
            cube,
            attachment_slices,
        };
        self.graphics
            .texture_allocated
            .fetch_add(requirements.size, std::sync::atomic::Ordering::AcqRel);
        self.graphics.images.insert(id, image);
        self.note_texture_write(id)?;
        let command = self.begin_graphics().map_err(|error| {
            texture_failure(id, spec, "begin-image-layout-command", &[]);
            eprintln!("vk.texture_failure error={error:?}");
            error
        })?;
        super::command::image_barrier(
            &self.logical.device,
            command,
            handle,
            aspect(spec.format),
            spec.levels,
            spec.layers,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
        );
        self.finish_graphics().map_err(|error| {
            texture_failure(id, spec, "submit-image-layout-command", &[]);
            eprintln!("vk.texture_failure error={error:?}");
            error
        })
    }

    pub fn destroy_sampler(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let sampler = self.graphics.samplers.remove(&id).ok_or(Error::Missing)?;
        self.defer_release(move |device| unsafe { device.destroy_sampler(sampler.handle, None) });
        Ok(())
    }
    pub fn destroy_texture_view(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let view = self.graphics.views.remove(&id).ok_or(Error::Missing)?;
        self.defer_release(move |device| unsafe { device.destroy_image_view(view.handle, None) });
        Ok(())
    }
    pub fn destroy_texture(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.views.values().any(|view| view.image == id) {
            return Err(Error::Phase);
        }
        let image = self.graphics.images.remove(&id).ok_or(Error::Missing)?;
        self.dependencies
            .forget(super::super::dependencies::Resource::Image(image.handle));
        self.defer_release(move |device| image.destroy(device));
        Ok(())
    }
}

fn texture_failure(id: u64, spec: &TextureSpec<'_>, operation: &str, predicates: &[&str]) {
    eprintln!(
        "vk.texture_failure operation={operation} id={id} failed_predicates={predicates:?} format={:?} extent={:?} levels={} layers={} kind={:?} view_kind={:?} usage={:?} view_formats={:?}",
        spec.format,
        spec.extent,
        spec.levels,
        spec.layers,
        spec.kind,
        spec.view_kind,
        spec.usage,
        spec.view_formats
    );
}
