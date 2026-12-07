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
    //! Exact material rows retain slot/bucket receipts; opaque read-only sampled
    //! uses retain only the coarse texture classes they can observe.
    use super::super::descriptors::{Descriptors, consumes_sampler};
    use super::*;
    use crate::graphics::guest_memory::DescriptorIdentity;
    use smallvec::SmallVec;

    impl Pools<'_> {
        pub(in crate::graphics::guest_shaders) fn class_witnesses(
            &self,
            class_mask: u16,
        ) -> Result<Option<SmallVec<[DescriptorWitness; 4]>>, BootFault> {
            let Some(pool) = self.textures else {
                return Ok(None);
            };
            let mut out: SmallVec<[DescriptorWitness; 4]> = SmallVec::new();
            let mut mask = class_mask;
            while mask != 0 {
                let class = mask.trailing_zeros() as u8;
                mask &= mask - 1;
                if let Some(w) = self.resources.descriptor_class_witness(pool, class)? {
                    out.push(w);
                } else {
                    return Ok(None);
                }
            }
            Ok((!out.is_empty()).then_some(out))
        }

        pub(in crate::graphics::guest_shaders) fn selection_witnesses(
            &self,
            analysis: &n::Analysis,
            words: &[Option<u32>],
            selected: &Descriptors<CheckedView>,
            directories: &[Option<DescriptorWitness>; 2],
        ) -> Result<
            (
                Vec<DescriptorWitness>,
                Option<(
                    SmallVec<[DescriptorWitness; 4]>,
                    Vec<DescriptorWitness>,
                    u16,
                )>,
            ),
            BootFault,
        > {
            if analysis.images.len() != words.len() {
                return Ok((directories.iter().flatten().cloned().collect(), None));
            }
            let mut tex_dir = false;
            let mut tex_classes = 0u16;
            let mut tex_slots: SmallVec<[u32; 16]> = SmallVec::new();
            let mut samp_dir = false;
            let mut samp_slots: SmallVec<[u32; 16]> = SmallVec::new();

            for (&usage, &word) in analysis.images.iter().zip(words) {
                let Some(word) = word else {
                    if usage.kind == n::ImageKind::Sampled && usage.access == n::ACCESS_READ {
                        if let Some(mask) = Resources::descriptor_usage_class_mask(usage) {
                            tex_classes |= mask;
                        } else {
                            tex_dir = true;
                        }
                        if consumes_sampler(usage) && usage.dimension_hint() != Some(6) {
                            samp_dir = true;
                        }
                    } else {
                        tex_dir = true;
                        if consumes_sampler(usage) {
                            samp_dir = true;
                        }
                    }
                    continue;
                };
                let image = word & ((1 << 20) - 1);
                tex_slots.push(image);
                if consumes_sampler(usage)
                    && selected.images.iter().any(|group| {
                        group.declaration.shape != n::ImageShape::Buffer
                            && group.declaration.instructions.contains(&usage.instruction)
                            && group.elements.get(&image).is_some()
                    })
                {
                    samp_slots.push(word >> 20);
                }
            }
            if tex_slots.len() > 1 {
                tex_slots.sort_unstable();
                tex_slots.dedup();
            }
            if samp_slots.len() > 1 {
                samp_slots.sort_unstable();
                samp_slots.dedup();
            }

            let mut witnesses = Vec::with_capacity(
                tex_slots.len() + samp_slots.len() + tex_classes.count_ones() as usize,
            );
            let mut class_witnesses: SmallVec<[DescriptorWitness; 4]> = SmallVec::new();
            let mut split_class_mask = 0u16;

            // Texture pool witnesses.
            if tex_dir {
                if let Some(dir) = &directories[0] {
                    witnesses.push(dir.clone());
                }
            } else if let Some(pool) = self.textures {
                let mut seen_buckets: SmallVec<[DescriptorIdentity; 8]> = SmallVec::new();
                let mut fallback = false;
                let mut mask = tex_classes;
                while mask != 0 {
                    let class = mask.trailing_zeros() as u8;
                    mask &= mask - 1;
                    if let Some(w) = self.resources.descriptor_class_witness(pool, class)? {
                        class_witnesses.push(w.clone());
                        witnesses.push(w);
                    } else {
                        fallback = true;
                        break;
                    }
                }
                if !fallback {
                    for slot in tex_slots {
                        if slot >= pool.count() {
                            fallback = true;
                            break;
                        }
                        let w = match self.resources.descriptor_slot_witness(pool, slot)? {
                            Some(w) => Some(w),
                            None => self.resources.descriptor_slot_bucket_witness(pool, slot)?,
                        };
                        if let Some(w) = w {
                            let id = w.identity();
                            if !matches!(id, DescriptorIdentity::SlotBucket { .. }) {
                                witnesses.push(w);
                            } else if !seen_buckets.contains(&id) {
                                seen_buckets.push(id);
                                witnesses.push(w);
                            }
                        } else {
                            fallback = true;
                            break;
                        }
                    }
                }
                if fallback || (!analysis.images.is_empty() && witnesses.is_empty()) {
                    witnesses.clear();
                    class_witnesses.clear();
                    if let Some(dir) = &directories[0] {
                        witnesses.push(dir.clone());
                    }
                } else if !class_witnesses.is_empty() {
                    split_class_mask = tex_classes;
                }
            }

            // Sampler pool witnesses.
            let sampler_start = witnesses.len();
            if samp_dir {
                if let Some(dir) = &directories[1] {
                    witnesses.push(dir.clone());
                }
            } else if let Some(pool) = self.samplers {
                let mut seen_buckets: SmallVec<[DescriptorIdentity; 8]> = SmallVec::new();
                let mut fallback = false;
                for slot in samp_slots {
                    if slot >= pool.count() {
                        fallback = true;
                        break;
                    }
                    let w = match self.resources.descriptor_slot_witness(pool, slot)? {
                        Some(w) => Some(w),
                        None => self.resources.descriptor_slot_bucket_witness(pool, slot)?,
                    };
                    if let Some(w) = w {
                        let id = w.identity();
                        if !matches!(id, DescriptorIdentity::SlotBucket { .. }) {
                            witnesses.push(w);
                        } else if !seen_buckets.contains(&id) {
                            seen_buckets.push(id);
                            witnesses.push(w);
                        }
                    } else {
                        fallback = true;
                        break;
                    }
                }
                if fallback {
                    witnesses.truncate(sampler_start);
                    if let Some(dir) = &directories[1] {
                        witnesses.push(dir.clone());
                    }
                }
            }

            let split = if split_class_mask != 0 && !class_witnesses.is_empty() {
                let stable = witnesses[class_witnesses.len()..].to_vec();
                Some((class_witnesses, stable, split_class_mask))
            } else {
                None
            };
            Ok((witnesses, split))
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

    pub fn has_registered_texture(&self, id: u32) -> Result<bool, BootFault> {
        let Some(pool) = self.textures.filter(|p| id < p.count()) else {
            return Ok(false);
        };
        Ok(self
            .resources
            .texture_descriptor(pool, id, false)?
            .is_some())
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
        cache: &Catalogues,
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
        cache: &Catalogues,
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
        cache: &Catalogues,
        witness: Option<&DescriptorWitness>,
    ) -> Result<Vec<u32>, BootFault> {
        if self.retained_only {
            return Err(fault("shader lead cannot enumerate opaque image selectors"));
        }
        Ok(self
            .catalogue(cache, witness)?
            .map_or_else(Vec::new, Catalogue::ids))
    }

    pub fn sampler_base(&self) -> u32 {
        self.samplers.map(|pool| pool.direct_base()).unwrap_or(0)
    }

    pub fn sampler_count(&self) -> u32 {
        self.samplers.map(|pool| pool.count()).unwrap_or(0)
    }

    pub fn sampler(&self, id: u32) -> Result<Option<[u8; 44]>, BootFault> {
        let Some(pool) = self.samplers.filter(|p| id < p.count()) else {
            return Ok(None);
        };
        self.resources.sampler_descriptor(pool, id)
    }

    pub fn wide_samplers(
        &self,
        cache: &Catalogues,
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
