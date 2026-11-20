//! Descriptor registries lend typed snapshots of real backing slots.
use super::{
    descriptors::{Directory, ImageClass},
    *,
};
use crate::graphics::guest_memory::{
    DescriptorPool, DescriptorWitness, PreparedTextureView, Resources, TextureBinding, TextureUsage,
};
use nvn::abi as vk;
use std::{cell::OnceCell, collections::BTreeMap};

#[derive(Clone)]
pub(super) enum CheckedView {
    Image(Arc<PreparedTextureView>),
    NullSlot(u64),
}

pub(super) struct Pools<'a> {
    pub(super) resources: &'a Resources,
    textures: Option<&'a DescriptorPool>,
    samplers: Option<&'a DescriptorPool>,
    opaque_images: OnceCell<BTreeMap<u32, TextureBinding>>,
    opaque_samplers: OnceCell<BTreeMap<u32, [u8; 44]>>,
}

impl<'a> Pools<'a> {
    pub fn new(
        resources: &'a Resources,
        textures: Option<&'a DescriptorPool>,
        samplers: Option<&'a DescriptorPool>,
    ) -> Self {
        Self {
            resources,
            textures,
            samplers,
            opaque_images: OnceCell::new(),
            opaque_samplers: OnceCell::new(),
        }
    }

    pub fn witnesses(&self, required: [bool; 2]) -> [Option<DescriptorWitness>; 2] {
        let pools = [self.textures, self.samplers];
        std::array::from_fn(|index| {
            pools[index]
                .filter(|_| required[index])
                .map(|pool| self.resources.descriptor_witness(pool))
        })
    }
}

impl Directory for Pools<'_> {
    type View = CheckedView;

    fn image(
        &self,
        id: u32,
        kind: n::ImageKind,
    ) -> Result<Option<(ImageClass, CheckedView)>, BootFault> {
        let Some(pool) = self.textures.filter(|p| id < p.count()) else {
            return Ok(None);
        };
        let storage = kind == n::ImageKind::Storage;
        let binding = if let Some(directory) = self.opaque_images.get() {
            directory.get(&id).cloned()
        } else {
            self.resources.texture_descriptor(pool, id, storage)?
        };
        let Some(texture) = binding else {
            return Ok(None);
        };
        if texture.descriptor_target() == 10 {
            // A texel-buffer TIC has no VkImageView. Leave it outside this
            // directory so an executed selection trips the native fault.
            return Ok(None);
        }
        let kind = if storage {
            TextureUsage::Storage
        } else {
            TextureUsage::Sampled
        };
        let view = texture.prepare_view(kind)?;
        let info = view.info();
        use n::ImageShape as I;
        use vk::ImageViewType as V;
        let (shape, arrayed) = match info.kind {
            V::TYPE_1D => (I::D1, false),
            V::TYPE_1D_ARRAY => (I::D1, true),
            V::TYPE_2D => (I::D2, false),
            V::TYPE_2D_ARRAY => (I::D2, true),
            V::TYPE_3D => (I::D3, false),
            V::CUBE => (I::Cube, false),
            V::CUBE_ARRAY => (I::Cube, true),
            other => return Err(fault(("unsupported native sampled/storage view", other))),
        };
        let depth = info.aspects.contains(vk::ImageAspectFlags::DEPTH);
        let component = if info.aspects == vk::ImageAspectFlags::STENCIL {
            n::Scalar::Uint
        } else {
            graphics::scalar(info.format)
        };
        let class = ImageClass {
            shape,
            component,
            arrayed,
            multisampled: texture.desc.samples > 1,
            depth,
            format: info.format.as_raw() as u32,
            texel_swizzle: [2, 3, 4, 5],
        };
        Ok(Some((class, CheckedView::Image(Arc::new(view)))))
    }

    fn null_sample(
        &self,
        usage: n::ImageUse,
    ) -> Result<Option<(ImageClass, CheckedView)>, BootFault> {
        let Some(pool) = self.textures else {
            return Ok(None);
        };
        let Some(at) = self.resources.unregistered_tic_zero(pool)? else {
            return Ok(None);
        };
        use n::ImageShape::*;
        let (shape, arrayed) = match usage.dimension {
            0 => (D1, false),
            1 => (D2, false),
            2 => (D3, false),
            3 => (Cube, false),
            4 => (D1, true),
            5 => (D2, true),
            7 => (Cube, true),
            _ => return Ok(None),
        };
        Ok(Some((
            ImageClass {
                shape,
                arrayed,
                component: n::Scalar::Float,
                format: 0,
                depth: false,
                multisampled: false,
                texel_swizzle: [2, 3, 4, 5],
            },
            CheckedView::NullSlot(at),
        )))
    }

    fn image_ids(&self, _kind: n::ImageKind) -> Result<Vec<u32>, BootFault> {
        let Some(pool) = self.textures else {
            return Ok(Vec::new());
        };
        Ok(self
            .opaque_images
            .get_or_init(|| {
                self.resources
                    .texture_descriptors(pool)
                    .into_iter()
                    .collect()
            })
            .keys()
            .copied()
            .collect())
    }

    fn sampler(&self, id: u32) -> Result<Option<[u8; 44]>, BootFault> {
        let Some(pool) = self.samplers.filter(|p| id < p.count()) else {
            return Ok(None);
        };
        if let Some(directory) = self.opaque_samplers.get() {
            Ok(directory.get(&id).copied())
        } else {
            self.resources.sampler_descriptor(pool, id)
        }
    }

    fn sampler_ids(&self) -> Result<Vec<u32>, BootFault> {
        let Some(pool) = self.samplers else {
            return Ok(Vec::new());
        };
        Ok(self
            .opaque_samplers
            .get_or_init(|| {
                self.resources
                    .sampler_descriptors(pool)
                    .into_iter()
                    .collect()
            })
            .keys()
            .copied()
            .collect())
    }
}
