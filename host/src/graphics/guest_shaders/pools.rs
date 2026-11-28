//! Descriptor registries lend typed snapshots of real backing slots.
use super::{
    descriptors::{ImageClass, SamplerRows},
    *,
};
use crate::graphics::guest_memory::{
    DescriptorPool, DescriptorStamp, DescriptorTexture, DescriptorWitness, PreparedTextureView,
    ReadResources as Resources, TextureUsage,
};
use nvn::abi as vk;
use std::cell::OnceCell;
mod catalogue;
mod receipts {
    //! Exact material rows retain slot receipts; incomplete selections retain the
    //! directory membership they may need on a later launch.
    use super::super::descriptors::{Descriptors, consumes_sampler};
    use super::*;
    use std::collections::BTreeSet;

    impl Pools<'_> {
        pub(in crate::graphics::guest_shaders) fn selection_witnesses(
            &self,
            analysis: &n::Analysis,
            words: &[Option<u32>],
            selected: &Descriptors<CheckedView>,
            directories: &[Option<DescriptorWitness>; 2],
        ) -> Result<Vec<DescriptorWitness>, BootFault> {
            Ok(self
                .exact_witnesses(analysis, words, selected)?
                .unwrap_or_else(|| directories.iter().flatten().cloned().collect()))
        }

        fn exact_witnesses(
            &self,
            analysis: &n::Analysis,
            words: &[Option<u32>],
            selected: &Descriptors<CheckedView>,
        ) -> Result<Option<Vec<DescriptorWitness>>, BootFault> {
            if analysis.images.len() != words.len() {
                return Ok(None);
            }
            let mut images = BTreeSet::new();
            let mut samplers = BTreeSet::new();
            for (&usage, &word) in analysis.images.iter().zip(words) {
                let Some(word) = word else { return Ok(None) };
                let image = word & ((1 << 20) - 1);
                let Some(group) = selected.images.iter().find(|group| {
                    !group.null
                        && group.declaration.instructions.contains(&usage.instruction)
                        && matches!(group.elements.get(&image), Some((CheckedView::Image(_), _)))
                }) else {
                    // A missing, incompatible or null candidate can become a new
                    // member after registration. Do not retain a false absence.
                    return Ok(None);
                };
                images.insert(image);
                if group.declaration.shape != n::ImageShape::Buffer && consumes_sampler(usage) {
                    let sampler = word >> 20;
                    if !selected
                        .samplers
                        .as_ref()
                        .is_some_and(|(_, rows)| rows.entries.contains_key(&sampler))
                    {
                        return Ok(None);
                    }
                    samplers.insert(sampler);
                }
            }
            let mut witnesses = Vec::with_capacity(images.len() + samplers.len());
            for (pool, slots) in [(self.textures, images), (self.samplers, samplers)] {
                for slot in slots {
                    let Some(pool) = pool else { return Ok(None) };
                    let Some(witness) = self.resources.descriptor_slot_witness(pool, slot)? else {
                        return Ok(None);
                    };
                    witnesses.push(witness);
                }
            }
            Ok(Some(witnesses))
        }
    }
}
use catalogue::Catalogue;
pub(super) use catalogue::{Catalogues, WideGroup};

#[derive(Clone)]
pub(super) enum CheckedView {
    Image(Arc<PreparedTextureView>),
    NullSlot(u64),
}

impl CheckedView {
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Image(a), Self::Image(b)) => Arc::ptr_eq(a, b) || a.same_view(b),
            (Self::NullSlot(a), Self::NullSlot(b)) => a == b,
            _ => false,
        }
    }
}

pub(super) type Candidate = Option<(ImageClass, CheckedView)>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ViewRequest {
    Sampled,
    SampledArray2D,
    Storage,
}

impl ViewRequest {
    pub fn for_use(usage: n::ImageUse) -> Self {
        match usage.kind {
            n::ImageKind::Sampled if usage.dimension_hint() == Some(5) => Self::SampledArray2D,
            n::ImageKind::Sampled => Self::Sampled,
            n::ImageKind::Storage => Self::Storage,
        }
    }
}

pub(super) struct Pools<'a> {
    pub(super) resources: &'a Resources,
    textures: Option<&'a DescriptorPool>,
    samplers: Option<&'a DescriptorPool>,
    opaque_images: OnceCell<Arc<Catalogue>>,
    records: &'a nvn::RecordingPool,
    retained_only: bool,
}

impl<'a> Pools<'a> {
    pub fn new(
        resources: &'a Resources,
        textures: Option<&'a DescriptorPool>,
        samplers: Option<&'a DescriptorPool>,
        records: &'a nvn::RecordingPool,
    ) -> Self {
        Self {
            resources,
            textures,
            samplers,
            opaque_images: OnceCell::new(),
            records,
            retained_only: false,
        }
    }

    pub fn compile_only(mut self) -> Self {
        self.retained_only = true;
        self
    }

    pub fn is_compile_only(&self) -> bool {
        self.retained_only
    }

    pub fn stamps(&self, required: [bool; 2]) -> Result<[Option<DescriptorStamp>; 2], BootFault> {
        let pools = [self.textures, self.samplers];
        let mut stamps = [None, None];
        for index in 0..2 {
            stamps[index] = pools[index]
                .filter(|_| required[index])
                .map(|pool| self.resources.descriptor_stamp(pool))
                .transpose()?;
        }
        Ok(stamps)
    }

    pub fn identities(&self, required: [bool; 2]) -> [u64; 2] {
        let pools = [self.textures, self.samplers];
        std::array::from_fn(|index| {
            pools[index]
                .filter(|_| required[index])
                .map_or(0, DescriptorPool::identity)
        })
    }
    pub fn image(&self, id: u32, request: ViewRequest) -> Result<Candidate, BootFault> {
        let Some(pool) = self.textures.filter(|p| id < p.count()) else {
            return Ok(None);
        };
        if let Some(directory) = self.opaque_images.get() {
            return directory.view(id, request);
        }
        let Some(texture) =
            self.resources
                .texture_descriptor(pool, id, request == ViewRequest::Storage)?
        else {
            return Ok(None);
        };
        checked_image(&texture, request)
    }

    pub fn null_sample(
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

    fn catalogue(
        &self,
        cache: &mut Catalogues,
        witness: Option<&DescriptorWitness>,
    ) -> Result<Option<&Catalogue>, BootFault> {
        let Some((pool, witness)) = self.textures.zip(witness) else {
            return Ok(None);
        };
        if self.opaque_images.get().is_none() {
            let catalogue = if self.retained_only {
                cache
                    .retained(self.resources, witness)
                    .ok_or_else(|| fault("shader lead lacks a retained image catalogue"))?
            } else {
                cache.get(self.resources, pool, witness)?
            };
            let _ = self.opaque_images.set(catalogue);
        }
        Ok(self.opaque_images.get().map(Arc::as_ref))
    }

    pub fn wide_sampled(
        &self,
        cache: &mut Catalogues,
        witness: Option<&DescriptorWitness>,
        request: ViewRequest,
    ) -> Result<Arc<[WideGroup]>, BootFault> {
        let Some(catalogue) = self.catalogue(cache, witness)? else {
            return Ok(Arc::default());
        };
        if self.retained_only {
            return Catalogues::retained_wide(catalogue, request)
                .ok_or_else(|| fault("shader lead lacks a retained typed image group"));
        }
        cache.wide(catalogue, request, self.records)
    }

    pub fn image_ids(
        &self,
        cache: &mut Catalogues,
        witness: Option<&DescriptorWitness>,
    ) -> Result<Vec<u32>, BootFault> {
        if self.retained_only {
            return Err(fault("shader lead cannot enumerate opaque image selectors"));
        }
        Ok(self
            .catalogue(cache, witness)?
            .map_or_else(Vec::new, Catalogue::ids))
    }

    pub fn sampler(&self, id: u32) -> Result<Option<[u8; 44]>, BootFault> {
        let Some(pool) = self.samplers.filter(|p| id < p.count()) else {
            return Ok(None);
        };
        self.resources.sampler_descriptor(pool, id)
    }

    pub fn wide_samplers(
        &self,
        cache: &mut Catalogues,
        witness: Option<&DescriptorWitness>,
    ) -> Result<Option<Arc<SamplerRows>>, BootFault> {
        let Some((pool, witness)) = self.samplers.zip(witness) else {
            return Ok(None);
        };
        if self.retained_only {
            return cache
                .retained_samplers(self.resources, witness)
                .map(Some)
                .ok_or_else(|| fault("shader lead lacks retained typed samplers"));
        }
        Ok(Some(cache.samplers(self.resources, pool, witness)?))
    }
}

fn checked_image(
    texture: &DescriptorTexture,
    request: ViewRequest,
) -> Result<Option<(ImageClass, CheckedView)>, BootFault> {
    if texture.descriptor_target() == 10 {
        // Texel-buffer TIC cannot name a VkImageView.
        return Ok(None);
    }
    let usage = if request == ViewRequest::Storage {
        TextureUsage::Storage
    } else {
        TextureUsage::Sampled
    };
    let view = if request == ViewRequest::SampledArray2D {
        let Some(view) = texture.sampled_array_view()? else {
            return Ok(None);
        };
        view
    } else {
        texture.prepare_view(usage)?
    };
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
    Ok(Some((class, CheckedView::Image(view))))
}
