use crate::{Error, PhysicalSlice, Pipeline, TextureView, context::Context};
use ash::vk;
use platform::fast_hash::{FastHashMap, FastHashSet};
use std::sync::Arc;
mod heap;
mod layout;
pub use layout::DescriptorLayout;
mod material;
pub(crate) mod sampler;
pub(crate) use heap::{HeapPlan, HeapPlans, image_heap_descriptors};
pub use material::DescriptorMaterial;
pub use material::{
    MaterialBinding, SampledArray, SampledArrayOwner, SampledBinding, SampledGroup, SampledImage,
    SampledPage, SampledRow, SampledRows, SamplerArray, SamplerGroup,
};
pub(crate) use material::{SurfaceSlice, WeakMaterial};
pub use sampler::{Sampler, SamplerOptions, SamplerViewDevice, SamplerViewRequirements};

#[derive(Clone)]
pub enum DescriptorValue {
    NullSampledImage,
    DeferredSampled(Arc<dyn SampledImage>),
    OrderedSampled(TextureView),
    Texture(TextureView),
    Sampler(Sampler),
    Combined(TextureView, Sampler),
    Buffer(PhysicalSlice),
}
#[derive(Clone)]
pub struct Descriptor {
    pub write: bool,
    pub binding: u32,
    pub element: u32,
    pub value: DescriptorValue,
}
#[derive(Clone)]
pub struct ShaderPacket {
    /// Exact selected guest sources, absent outside bounded source diagnostics.
    pub diagnostic_sources: Option<Arc<[[u8; 32]]>>,
    pub null_checks: Vec<Arc<[crate::NullCheck]>>,
    pub roots: [u64; 8],
    /// Graphics reads a packed rate palette from the otherwise compute-only
    /// root lane. Even an all-zero operand must reach the shader.
    pub rate_palette_push: bool,
    pub immutable_roots: Arc<[(u8, crate::ImmutableRoot)]>,
    pub uses: crate::ShaderInputs,
    /// Original immutable material owners, in guest order, without a second array owner.
    pub materials: [Option<DescriptorMaterial>; 8],
    pub qualifiers: Vec<Arc<dyn TextureQualifier>>,
    /// Any shader stage in this launch emits global memory writes (`STG`/`ATOM`)
    /// through the 2-level page table.
    pub global_writes: bool,
}

/// A four-byte selector operand at its original guest and admitted physical address.
#[derive(Clone, Copy, Debug)]
pub struct TextureInput {
    pub physical: u64,
    pub guest: u64,
    pub origin: TextureInputOrigin,
}

#[derive(Clone, Copy, Debug)]
pub enum TextureInputOrigin {
    ConstantBank {
        bank: u8,
        byte: u32,
    },
    GlobalLoad {
        instruction: u32,
        width: u32,
        word_offset: u32,
    },
}

/// Reader supplying authoritative, operation-local physical words to a `TextureQualifier`.
pub trait TextureWordReader {
    fn read_word(&mut self, input: TextureInput) -> Option<u32>;
    /// Optional bulk fast path for contiguous strided reads at
    /// `physical + k * step` (`k in 0..count`, 4 bytes each). When `key_range`
    /// is `Some((lo, hi, mask))`, only words with `(word & mask) in lo..=hi`
    /// need be delivered to `accept`. Returns `true` only when the entire range
    /// is proven unblocked and directly readable; returns `false` without
    /// invoking `accept` to fall back to per-word `read_word`.
    fn visit_strided(
        &mut self,
        _physical: u64,
        _step: u32,
        _count: u64,
        _key_range: Option<(u32, u32, u32)>,
        _accept: Option<&mut dyn FnMut(u32)>,
    ) -> bool {
        false
    }
}

/// Optional proof over the original queued shader inputs. It never replaces
/// an executed guest read or changes shader-visible descriptor ordinals.
pub trait TextureQualifier: Send + Sync {
    fn material(&self) -> usize;
    fn source(&self) -> &[u8; 32];
    /// Visit candidate input words without resolving any descriptor rows.
    fn project(&self, reader: &mut dyn TextureWordReader);
    /// The reader supplies authoritative, operation-local physical words.
    /// Returns sorted unique ordinals in the logical descriptor material, or
    /// `None` to consume its complete footprint.
    fn select(&self, reader: &mut dyn TextureWordReader) -> Option<Vec<usize>>;
}

pub(crate) enum Bound {
    Set(SetBound),
    Heap(heap::HeapBound),
}
impl Bound {
    pub(crate) fn retained_heap_bytes(&self) -> u64 {
        match self {
            Self::Heap(heap) => heap.snapshot.allocation_bytes(),
            Self::Set(_) => 0,
        }
    }
}
pub(crate) struct SetBound {
    ctx: Arc<Context>,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
    _materials: [Option<DescriptorMaterial>; 8],
}
#[derive(Default)]
pub(crate) struct BindingCache {
    // Retained commands, not an installed pipeline, own the bound resources.
    live: FastHashMap<[usize; 8], std::sync::Weak<Bound>>,
}
impl Drop for SetBound {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_descriptor_pool(self.pool, None) }
    }
}
impl Pipeline {
    pub(crate) fn bind(
        &self,
        materials: &[Option<DescriptorMaterial>; 8],
        draw_layout: Option<&crate::DescriptorLayout>,
    ) -> Result<Option<Arc<Bound>>, Error> {
        let p = &self.0;
        if materials
            .iter()
            .flatten()
            .any(|stage| stage.ordered_count() != 0)
        {
            return Err(Error::Invalid("binding unresolved descriptor material"));
        }
        if let Some(plan) = &p.heap {
            return plan
                .bind(
                    &p.ctx,
                    &p.bindings,
                    materials,
                    draw_layout
                        .ok_or(Error::Invalid("heap launch lacks live descriptor layout"))?,
                )
                .map(Some);
        }
        let count = materials
            .iter()
            .flatten()
            .map(DescriptorMaterial::descriptor_count)
            .sum();
        if count == 0 && p.bindings.is_empty() {
            return Ok(None);
        }
        let mut key = [0; 8];
        for (id, stage) in key.iter_mut().zip(materials.iter().flatten()) {
            *id = stage.identity();
        }
        let mut cache = p
            .cache
            .lock()
            .map_err(|_| Error::Invalid("descriptor cache poisoned"))?;
        if let Some(b) = cache.live.get(&key).and_then(std::sync::Weak::upgrade) {
            return Ok(Some(b));
        }
        let entries = || {
            materials
                .iter()
                .flatten()
                .flat_map(DescriptorMaterial::fallback_descriptors)
        };
        let mut counts = FastHashMap::<vk::DescriptorType, u32>::default();
        for b in p.bindings.values() {
            *counts.entry(b.kind).or_default() += b.count;
        }
        let sizes = counts
            .into_iter()
            .map(|(ty, descriptor_count)| vk::DescriptorPoolSize {
                ty,
                descriptor_count,
            })
            .collect::<Vec<_>>();
        let ctx = &p.ctx;
        let pool = unsafe {
            ctx.vk.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
        }?;
        let mut bound = SetBound {
            ctx: ctx.clone(),
            pool,
            set: vk::DescriptorSet::null(),
            _materials: materials.clone(),
        };
        let layouts = [p.set];
        bound.set = unsafe {
            ctx.vk.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&layouts),
            )
        }?[0];
        let mut images = Vec::with_capacity(count);
        let mut buffers = Vec::with_capacity(count);
        let mut used = FastHashSet::default();
        let mut occupied = FastHashMap::<u32, (u32, u32)>::default();
        for d in entries() {
            let b = p
                .bindings
                .get(&d.binding)
                .ok_or(Error::Invalid("absent descriptor slot"))?;
            if d.element >= b.count || !used.insert((d.binding, d.element)) {
                return Err(Error::Invalid("descriptor array element"));
            }
            let (n, end) = occupied.entry(d.binding).or_default();
            *n += 1;
            *end = (*end).max(d.element + 1);
            use DescriptorValue as V;
            use vk::DescriptorType as T;
            if d.write && !matches!(b.kind, T::STORAGE_IMAGE | T::STORAGE_BUFFER) {
                return Err(Error::Invalid("write through read-only descriptor"));
            }
            let mut img = vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL);
            let mut buf = vk::DescriptorBufferInfo::default();
            match (&d.value, b.kind) {
                (V::Texture(v), T::SAMPLED_IMAGE | T::STORAGE_IMAGE)
                | (V::Combined(v, _), T::COMBINED_IMAGE_SAMPLER) => {
                    let usage = if b.kind == T::STORAGE_IMAGE {
                        vk::ImageUsageFlags::STORAGE
                    } else {
                        vk::ImageUsageFlags::SAMPLED
                    };
                    if !v.info().usage.contains(usage) {
                        return Err(Error::Invalid("descriptor view usage"));
                    }
                    if !Arc::ptr_eq(ctx, &v.surface().0.ctx) {
                        return Err(Error::WrongDevice);
                    }
                    img.image_view = v.0.handle;
                }
                (V::NullSampledImage, T::SAMPLED_IMAGE) if ctx.caps.null_descriptor => {}
                (V::Sampler(_), T::SAMPLER) => {}
                (V::Buffer(s), T::UNIFORM_BUFFER | T::STORAGE_BUFFER) => {
                    if !Arc::ptr_eq(ctx, &s.span.buffer.ctx) {
                        return Err(Error::WrongDevice);
                    }
                    buf = buf
                        .buffer(s.span.buffer.handle)
                        .offset(s.span.offset)
                        .range(s.size());
                }
                _ => {
                    return Err(Error::Invalid(
                        "descriptor value does not match installed slot",
                    ));
                }
            }
            if let V::Sampler(s) | V::Combined(_, s) = &d.value {
                if !Arc::ptr_eq(ctx, &s.0.ctx) {
                    return Err(Error::WrongDevice);
                }
                img.sampler = s.0.handle;
            }
            images.push(img);
            buffers.push(buf);
        }
        for b in p.bindings.values() {
            let sparse = materials.iter().flatten().any(|m| m.sparse(b.binding));
            let (n, end) = occupied.get(&b.binding).copied().unwrap_or_default();
            if sparse {
                if b.runtime
                    && b.kind == vk::DescriptorType::SAMPLED_IMAGE
                    && ctx.caps.partial_descriptors
                {
                    continue;
                }
                return Err(Error::Invalid(
                    "sparse material requires a partially bound sampled array",
                ));
            }
            if n == 0 || end != n || (n != b.count && !(b.runtime && ctx.caps.partial_descriptors))
            {
                return Err(Error::Invalid("descriptor packet missing bound prefix"));
            }
        }
        let writes = entries()
            .enumerate()
            .map(|(i, d)| {
                let w = vk::WriteDescriptorSet::default()
                    .dst_set(bound.set)
                    .dst_binding(d.binding)
                    .dst_array_element(d.element)
                    .descriptor_type(p.bindings[&d.binding].kind);
                if matches!(d.value, DescriptorValue::Buffer(_)) {
                    w.buffer_info(&buffers[i..=i])
                } else {
                    w.image_info(&images[i..=i])
                }
            })
            .collect::<Vec<_>>();
        unsafe { ctx.vk.update_descriptor_sets(&writes, &[]) };
        let bound = Arc::new(Bound::Set(bound));
        if cache.live.len() >= 128 && cache.live.len() % 64 == 0 {
            cache.live.retain(|_, b| b.strong_count() != 0);
        }
        cache.live.insert(key, Arc::downgrade(&bound));
        Ok(Some(bound))
    }
}
