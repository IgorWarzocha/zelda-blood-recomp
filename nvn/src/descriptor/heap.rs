//! Retained heap schema and immutable, operation-local material snapshots.
use super::*;
mod snapshot;
use crate::BindingLayout;
use native_vk::graphics::{
    GraphicsHeapBindingArray, GraphicsHeapPlan, GraphicsHeapSnapshot, HeapDescriptor,
};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex, OnceLock, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

type FastMap<K, V> = platform::fast_hash::FastHashMap<K, V>;

const BUFFER_DESCRIPTOR_LIMIT: usize = 32768;

#[derive(Default)]
pub(crate) struct HeapPlans {
    schemas: Mutex<FastMap<Vec<BindingLayout>, Weak<HeapPlan>>>,
    buffers: RwLock<FastMap<(vk::DescriptorType, u64, u64), HeapDescriptor>>,
}

impl HeapPlans {
    pub(super) fn buffer_descriptor(
        &self,
        ctx: &Context,
        kind: vk::DescriptorType,
        address: u64,
        size: u64,
    ) -> Result<HeapDescriptor, Error> {
        let key = (kind, address, size);
        if let Some(cached) = self
            .buffers
            .read()
            .map_err(|_| Error::Invalid("buffer descriptor cache poisoned"))?
            .get(&key)
        {
            return Ok(cached.clone());
        }
        let encoded =
            unsafe { ctx.renderer.encode_heap_buffer(kind, address, size) }.map_err(error)?;
        let mut cache = self
            .buffers
            .write()
            .map_err(|_| Error::Invalid("buffer descriptor cache poisoned"))?;
        if let Some(existing) = cache.get(&key) {
            return Ok(existing.clone());
        }
        if cache.len() >= BUFFER_DESCRIPTOR_LIMIT {
            cache.clear();
        }
        cache.insert(key, encoded.clone());
        Ok(encoded)
    }
}

pub(crate) struct HeapPlan {
    pub vk: GraphicsHeapPlan,
    cache: RwLock<Bindings>,
    null_sampled: OnceLock<Result<HeapDescriptor, Error>>,
    null_array: OnceLock<native_vk::graphics::GraphicsHeapBindingArray>,
}

const STRONG_RING_LIMIT: usize = 512;
const STRONG_RING_WORDS: usize = STRONG_RING_LIMIT / 64;
const STRONG_RING_MAX_PRIVATE_BYTES: u64 = 64 * 1024;

struct CacheEntry {
    bound: Weak<Bound>,
    ring_slot: u16,
}

struct RingSlot {
    owners: [Option<WeakMaterial>; 8],
    bound: Arc<Bound>,
}

struct Bindings {
    live: FastMap<Key, CacheEntry>,
    ring: Vec<Option<RingSlot>>,
    touched: [AtomicU64; STRONG_RING_WORDS],
    hand: usize,
    prune_at: usize,
}
impl Default for Bindings {
    fn default() -> Self {
        Self {
            live: FastMap::default(),
            ring: Vec::new(),
            touched: std::array::from_fn(|_| AtomicU64::new(0)),
            hand: 0,
            prune_at: 256,
        }
    }
}
impl Bindings {
    #[inline]
    fn touch(&self, slot: u16, bound: &Arc<Bound>) {
        let idx = slot as usize;
        if let Some(Some(entry)) = self.ring.get(idx)
            && Arc::ptr_eq(&entry.bound, bound)
        {
            let word = &self.touched[idx >> 6];
            let bit = 1u64 << (idx & 63);
            if (word.load(Ordering::Relaxed) & bit) == 0 {
                word.fetch_or(bit, Ordering::Relaxed);
            }
        }
    }

    fn retain_strong(&mut self, owners: [Option<WeakMaterial>; 8], bound: Arc<Bound>) -> u16 {
        let slot = if self.ring.len() < STRONG_RING_LIMIT {
            let idx = self.ring.len();
            self.ring.push(Some(RingSlot { owners, bound }));
            idx
        } else {
            let chosen = loop {
                let idx = self.hand;
                self.hand = (self.hand + 1) % STRONG_RING_LIMIT;
                let dead = self.ring[idx]
                    .as_ref()
                    .is_none_or(|r| r.owners.iter().flatten().any(|m| !m.is_live()));
                if dead {
                    break idx;
                }
                let word = self.touched[idx >> 6].get_mut();
                let bit = 1u64 << (idx & 63);
                if (*word & bit) != 0 {
                    *word &= !bit;
                } else {
                    break idx;
                }
            };
            self.ring[chosen] = Some(RingSlot { owners, bound });
            chosen
        };
        *self.touched[slot >> 6].get_mut() |= 1u64 << (slot & 63);
        slot as u16
    }

    fn prune_dead(&mut self) {
        for (idx, slot) in self.ring.iter_mut().enumerate() {
            if slot
                .as_ref()
                .is_some_and(|r| r.owners.iter().flatten().any(|m| !m.is_live()))
            {
                *slot = None;
                *self.touched[idx >> 6].get_mut() &= !(1u64 << (idx & 63));
            }
        }
        self.live.retain(|key, entry| {
            entry.bound.strong_count() != 0
                && key.owners.iter().flatten().all(WeakMaterial::is_live)
        });
        self.prune_at = self.live.len().saturating_mul(2).max(256);
    }
}

struct Key {
    owners: [Option<WeakMaterial>; 8],
    layouts: super::DescriptorLayout,
}
impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.layouts.same_owner(&other.layouts)
            && self.owners.iter().zip(&other.owners).all(|(a, b)| {
                a.as_ref().map(WeakMaterial::identity) == b.as_ref().map(WeakMaterial::identity)
            })
    }
}
impl Eq for Key {}
impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for owner in &self.owners {
            std::hash::Hash::hash(&owner.as_ref().map(WeakMaterial::identity), state);
        }
        std::hash::Hash::hash(&self.layouts.identity(), state);
    }
}

pub(crate) struct HeapBound {
    pub snapshot: GraphicsHeapSnapshot,
}

pub(super) fn error(e: native_vk::Error) -> Error {
    Error::Loader(format!("retained graphics descriptor heap: {e:?}"))
}

impl HeapPlans {
    pub fn get(
        &self,
        ctx: &Context,
        bindings: &BTreeMap<u32, BindingLayout>,
    ) -> Result<Arc<HeapPlan>, Error> {
        let key: Vec<_> = bindings.values().copied().collect();
        let mut cache = self
            .schemas
            .lock()
            .map_err(|_| Error::Invalid("heap schema cache poisoned"))?;
        if let Some(plan) = cache.get(&key).and_then(Weak::upgrade) {
            return Ok(plan);
        }
        let rows: Vec<_> = key
            .iter()
            .flat_map(|b| {
                let mut stages = b.stages.as_raw();
                std::iter::from_fn(move || {
                    if stages == 0 {
                        return None;
                    }
                    let stage = 1 << stages.trailing_zeros();
                    stages &= !stage;
                    Some((
                        vk::ShaderStageFlags::from_raw(stage),
                        b.binding,
                        b.kind,
                        b.runtime,
                    ))
                })
            })
            .collect();
        let plan = Arc::new(HeapPlan {
            vk: ctx.renderer.graphics_heap_plan(&rows).map_err(error)?,
            cache: Default::default(),
            null_sampled: OnceLock::new(),
            null_array: OnceLock::new(),
        });
        if cache.len() >= 256 && cache.len() % 64 == 0 {
            cache.retain(|_, p| p.strong_count() != 0);
        }
        cache.insert(key, Arc::downgrade(&plan));
        Ok(plan)
    }
}

impl HeapPlan {
    // A singleton belongs to its exact original view or sampler, not a material.
    fn singleton<'a>(
        &'a self,
        ctx: &Context,
        kind: vk::DescriptorType,
        descriptor: &'a Descriptor,
        encoded: &HeapDescriptor,
    ) -> Result<Option<&'a GraphicsHeapBindingArray>, Error> {
        let slot = match &descriptor.value {
            DescriptorValue::Texture(view) => {
                &view.0.heap_singletons[usize::from(kind == vk::DescriptorType::STORAGE_IMAGE)]
            }
            DescriptorValue::Sampler(sampler) => &sampler.0.heap_singleton,
            DescriptorValue::NullSampledImage => &self.null_array,
            _ => return Ok(None),
        };
        if slot.get().is_none() {
            let array = ctx
                .renderer
                .graphics_heap_singleton(encoded)
                .map_err(error)?;
            let _ = slot.set(array);
        }
        Ok(slot.get())
    }

    pub fn bind(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: &[Option<DescriptorMaterial>; 8],
        layouts: &super::DescriptorLayout,
    ) -> Result<Arc<Bound>, Error> {
        let key = Key {
            owners: materials
                .each_ref()
                .map(|m| m.as_ref().map(DescriptorMaterial::downgrade)),
            layouts: layouts.clone(),
        };
        {
            let cache = self
                .cache
                .read()
                .map_err(|_| Error::Invalid("heap material cache poisoned"))?;
            if let Some(entry) = cache.live.get(&key)
                && let Some(bound) = entry.bound.upgrade()
            {
                let slot = entry.ring_slot;
                if slot != u16::MAX {
                    cache.touch(slot, &bound);
                }
                return Ok(bound);
            }
        }
        let live = layouts.qualify(self, schema)?;
        // The original material serializes its own publication. This weak
        // combination index never owns row admission or device allocation.
        let rows = materials.iter().flatten();
        let snapshot = if let Some(snapshot) = self.compose(ctx, schema, rows.clone(), &live)? {
            snapshot
        } else {
            self.snapshot(ctx, schema, rows, &live)?
        };
        let keep_strong = snapshot.allocation_bytes() <= STRONG_RING_MAX_PRIVATE_BYTES;
        // The native snapshot keeps the immutable heap/table storage. The
        // qualified Launch packet owns the exact descriptor targets.
        let bound = Arc::new(Bound::Heap(HeapBound { snapshot }));
        let mut cache = self
            .cache
            .write()
            .map_err(|_| Error::Invalid("heap material cache poisoned"))?;
        // Reconcile a parallel publisher before retaining a duplicate wrapper.
        if let Some(entry) = cache.live.get(&key)
            && let Some(prior) = entry.bound.upgrade()
        {
            let slot = entry.ring_slot;
            if slot != u16::MAX {
                cache.touch(slot, &prior);
            }
            return Ok(prior);
        }
        let ring_slot = if keep_strong {
            cache.retain_strong(key.owners.clone(), bound.clone())
        } else {
            u16::MAX
        };
        cache.live.insert(
            key,
            CacheEntry {
                bound: Arc::downgrade(&bound),
                ring_slot,
            },
        );
        if cache.live.len() >= cache.prune_at {
            cache.prune_dead();
        }
        Ok(bound)
    }

    fn compose<'a>(
        &self,
        ctx: &Arc<Context>,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: impl Iterator<Item = &'a DescriptorMaterial> + Clone,
        live: &Arc<super::layout::Qualified>,
    ) -> Result<Option<GraphicsHeapSnapshot>, Error> {
        if !self.vk.uses_resident_heap() || schema.len() > 32 {
            return Ok(None);
        }
        // A binding split between materials must retain the original joint
        // admission. It cannot be qualified as a complete independent product.
        let mut supplied = [0u32; 32];
        let mut supplied_len = 0usize;
        for material in materials.clone() {
            for &binding in material.binding_ids() {
                if !schema.contains_key(&binding) || supplied[..supplied_len].contains(&binding) {
                    return Ok(None);
                }
                if supplied_len == supplied.len() {
                    return Ok(None);
                }
                supplied[supplied_len] = binding;
                supplied_len += 1;
            }
        }
        if supplied_len != schema.len() {
            // Missing bindings are valid only when every missing schema entry
            // is a sparse-empty sampled runtime array (satisfied by empty_indices).
            for (&binding, layout) in schema {
                if supplied[..supplied_len].contains(&binding) {
                    continue;
                }
                let sparse = materials.clone().any(|m| m.sparse(binding));
                let count = live.bindings.get(&binding).map_or(0, |b| b.count);
                if !(layout.runtime
                    && layout.kind == vk::DescriptorType::SAMPLED_IMAGE
                    && (sparse || count == 0))
                {
                    return Ok(None);
                }
            }
        }
        let mut products: smallvec::SmallVec<[_; 8]> = smallvec::SmallVec::new();
        for material in materials {
            if material.binding_ids().is_empty() {
                continue;
            }
            let Some(product) = material.binding_product(ctx, self, schema, live)? else {
                return Ok(None);
            };
            products.push(product);
        }
        ctx.renderer
            .graphics_heap_composed_snapshot(&self.vk, &products)
            .map_err(error)
    }

    fn encode<'a>(
        &'a self,
        ctx: &Context,
        kind: vk::DescriptorType,
        d: &'a Descriptor,
    ) -> Result<Encoded<'a>, Error> {
        use DescriptorValue as V;
        use vk::DescriptorType as T;
        if d.write && !matches!(kind, T::STORAGE_IMAGE | T::STORAGE_BUFFER) {
            return Err(Error::Invalid("write through read-only heap descriptor"));
        }
        let bytes = match (&d.value, kind) {
            (V::Texture(view), T::SAMPLED_IMAGE | T::STORAGE_IMAGE) => {
                if !std::ptr::eq(ctx, view.surface().0.ctx.as_ref()) {
                    return Err(Error::WrongDevice);
                }
                &view.0.heap[usize::from(kind == T::STORAGE_IMAGE)]
            }
            (V::Sampler(sampler), T::SAMPLER) => {
                if !std::ptr::eq(ctx, sampler.0.ctx.as_ref()) {
                    return Err(Error::WrongDevice);
                }
                &sampler.0.heap
            }
            (V::NullSampledImage, T::SAMPLED_IMAGE) if ctx.caps.null_descriptor => {
                return match self
                    .null_sampled
                    .get_or_init(|| ctx.renderer.encode_heap_null_sampled_image().map_err(error))
                {
                    Ok(bytes) => Ok(Encoded::Borrowed(bytes)),
                    Err(e) => Err(e.clone()),
                };
            }
            (V::Buffer(slice), T::UNIFORM_BUFFER | T::STORAGE_BUFFER) => {
                if !std::ptr::eq(ctx, slice.span.buffer.ctx.as_ref()) {
                    return Err(Error::WrongDevice);
                }
                let bytes =
                    ctx.heap_plans
                        .buffer_descriptor(ctx, kind, slice.address(), slice.size())?;
                return Ok(Encoded::Owned(bytes));
            }
            _ => {
                return Err(Error::Invalid(
                    "descriptor value does not match heap schema",
                ));
            }
        };
        bytes
            .as_ref()
            .map(Encoded::Borrowed)
            .ok_or(Error::Invalid("descriptor view usage"))
    }
}

enum Encoded<'a> {
    Borrowed(&'a HeapDescriptor),
    Owned(HeapDescriptor),
}

impl Encoded<'_> {
    fn get(&self) -> &HeapDescriptor {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::Owned(bytes) => bytes,
        }
    }
}

pub(crate) fn image_heap_descriptors(
    ctx: &Context,
    info: &vk::ImageViewCreateInfo<'_>,
    usage: vk::ImageUsageFlags,
) -> Result<[Option<HeapDescriptor>; 2], Error> {
    let mut bytes = [None, None];
    if ctx.caps.graphics_descriptor_heap {
        for (i, (flag, ty)) in [
            (
                vk::ImageUsageFlags::SAMPLED,
                vk::DescriptorType::SAMPLED_IMAGE,
            ),
            (
                vk::ImageUsageFlags::STORAGE,
                vk::DescriptorType::STORAGE_IMAGE,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if usage.contains(flag) {
                bytes[i] = Some(
                    unsafe {
                        ctx.renderer
                            .encode_heap_image(ty, info, vk::ImageLayout::GENERAL)
                    }
                    .map_err(error)?,
                );
            }
        }
    }
    Ok(bytes)
}
