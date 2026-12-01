//! Facts admitted from the actual HDR origin launch, not from dimensions
//! of a swapchain or a guessed guest address.
use crate::{Error, PhysicalSlice, TextureView, context::Context};
use ash::vk;
use native_vk::scene::CAMERA_BYTES;
use std::sync::Arc;

#[derive(Clone)]
pub struct SceneOrigin {
    pub(super) depth: TextureView,
    pub(super) hdr: TextureView,
    pub(super) camera: PhysicalSlice,
}

pub struct SceneHdr(TextureView);

impl SceneHdr {
    /// The host supplies the exact reader's bound slot ten and actual color
    /// zero. Unrelated bindings of the same shader have no HDR witness.
    pub fn qualify(sampled: TextureView, color_zero: &TextureView) -> Result<Option<Self>, Error> {
        let hdr = sampled.surface();
        let original = color_zero.surface();
        if !Arc::ptr_eq(&hdr.0, &original.0) {
            return Ok(None);
        }
        let rgb = [
            vk::ComponentSwizzle::R,
            vk::ComponentSwizzle::G,
            vk::ComponentSwizzle::B,
        ];
        let [r, g, b, _] = sampled.info().swizzle;
        if ![r, g, b]
            .into_iter()
            .zip(rgb)
            .all(|(mapped, channel)| mapped == vk::ComponentSwizzle::IDENTITY || mapped == channel)
        {
            return Err(Error::Invalid(
                "scene HDR RGB differs from the original render channels",
            ));
        }
        let color = vk::Format::B10G11R11_UFLOAT_PACK32;
        let aspect = vk::ImageAspectFlags::COLOR;
        qualified(&sampled, color, aspect, vk::ImageUsageFlags::SAMPLED)?;
        qualified(
            color_zero,
            color,
            aspect,
            vk::ImageUsageFlags::COLOR_ATTACHMENT,
        )?;
        Ok(Some(Self(sampled)))
    }
}

#[derive(Clone, Copy)]
pub struct CameraCpuLocation {
    pub cpu_address: u64,
    pub pool_serial: u64,
    pub pool_offset: u64,
    pub physical_address: u64,
}

impl SceneOrigin {
    pub fn hdr_surface(&self) -> &crate::Surface {
        self.hdr.surface()
    }

    pub fn depth_surface(&self) -> &crate::Surface {
        self.depth.surface()
    }

    pub fn diagnostic_camera(&self) -> &PhysicalSlice {
        &self.camera
    }

    /// Guest CPU location of the contiguous 336-byte camera UBO when backed by
    /// a single current CPU-accessible mapping. Grants geometry only; caller
    /// must verify no active GPU writer overlaps the interval.
    pub fn camera_cpu_location(&self) -> Option<CameraCpuLocation> {
        let mut witnesses = self.camera.mapping_witnesses();
        let witness = witnesses.next()?;
        if witnesses.next().is_some() || !witness.0.current() {
            return None;
        }
        let (origin, _) = witness.0.cpu_origin()?;
        let physical_address = self.camera.address();
        let (pool_serial, cpu_address) = origin.cpu_alias(physical_address, CAMERA_BYTES)?;
        Some(CameraCpuLocation {
            cpu_address,
            pool_serial,
            pool_offset: self.camera.span.offset,
            physical_address,
        })
    }

    /// The camera is consumed by the scene marker before its ordinary draw.
    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.camera.mapping_witnesses()
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        query.surface(self.hdr.surface())
            || query.surface(self.depth.surface())
            || self.camera.referred_by(query)
    }

    pub fn new(hdr: SceneHdr, depth: TextureView, camera: PhysicalSlice) -> Result<Self, Error> {
        qualified(
            &depth,
            vk::Format::D32_SFLOAT,
            vk::ImageAspectFlags::DEPTH,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        )?;
        if !depth
            .surface()
            .0
            .info
            .usage
            .contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || hdr.0.surface().0.info.extent != depth.surface().0.info.extent
            || camera.size() != CAMERA_BYTES
            || camera.span.offset % 4 != 0
        {
            return Err(Error::Invalid(
                "scene requires copyable D32 and the exact aligned camera UBO",
            ));
        }
        Ok(Self {
            depth,
            hdr: hdr.0,
            camera,
        })
    }

    pub fn hdr_identity(&self) -> u64 {
        self.hdr.surface().identity()
    }

    pub fn extent(&self) -> [u32; 2] {
        let [x, y, _] = self.hdr.surface().0.info.extent;
        [x, y]
    }

    pub(super) fn on_device(&self, device: &Arc<Context>) -> bool {
        Arc::ptr_eq(device, &self.depth.surface().0.ctx)
            && Arc::ptr_eq(device, &self.hdr.surface().0.ctx)
            && Arc::ptr_eq(device, &self.camera.span.buffer.ctx)
    }
}

fn qualified(
    view: &TextureView,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
    usage: vk::ImageUsageFlags,
) -> Result<(), Error> {
    let resource = &view.surface().0;
    let actual = view.info();
    if actual.kind != vk::ImageViewType::TYPE_2D
        || resource.info.kind != vk::ImageType::TYPE_2D
        || actual.format != format
        || resource.format != format
        || actual.aspects != aspect
        || !actual.usage.contains(usage)
        || actual.levels != (0..1)
        || resource.info.levels != 1
        || actual.layers != (0..1)
        || resource.info.layers != 1
        || resource.info.samples != 1
    {
        return Err(Error::Invalid(
            "scene source must be a whole single-sample 2D view",
        ));
    }
    Ok(())
}

/// Geometry contract shared by the qualified companion views. A compatible
/// storage alias can have a different view format from its image allocation.
pub fn whole_2d_extent(view: &TextureView) -> Result<[u32; 2], Error> {
    let info = view.info();
    let resource = &view.surface().0.info;
    if info.kind != vk::ImageViewType::TYPE_2D
        || resource.kind != vk::ImageType::TYPE_2D
        || info.levels != (0..1)
        || info.layers != (0..1)
        || resource.levels != 1
        || resource.layers != 1
        || resource.samples != 1
    {
        return Err(Error::Invalid(
            "FSR companion requires a whole single-sample 2D image",
        ));
    }
    Ok([resource.extent[0], resource.extent[1]])
}
