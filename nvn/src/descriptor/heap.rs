//! Retained heap schema and immutable, operation-local material snapshots.
use super::*;
mod snapshot;
use crate::BindingLayout;
use native_vk::graphics::{
    GraphicsHeapBindingArray, GraphicsHeapPlan, GraphicsHeapSnapshot, HeapDescriptor,
};
use std::{
    collections::BTreeMap,
    hash::{BuildHasherDefault, Hasher},
    sync::{
        Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }
    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.write_u64(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHash>>;

const BUFFER_DESCRIPTOR_LIMIT: usize = 8192;

#[derive(Default)]
pub(crate) struct HeapPlans {
    schemas: Mutex<FastMap<Vec<BindingLayout>, Weak<HeapPlan>>>,
    buffers: Mutex<FastMap<(vk::DescriptorType, u64, u64), HeapDescriptor>>,
    hits: AtomicU64,
    snapshots: AtomicU64,
    descriptor_rows: AtomicU64,
    capacity_rows: AtomicU64,
    addressed_rows: AtomicU64,
    allocated_bytes: AtomicU64,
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
            .lock()
            .map_err(|_| Error::Invalid("buffer descriptor cache poisoned"))?
            .get(&key)
        {
            return Ok(cached.clone());
        }
        let encoded = unsafe { ctx.renderer.encode_heap_buffer(kind, address, size) }.map_err(error)?;
        let mut cache = self
            .buffers
            .lock()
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
    cache: Mutex<Bindings>,
    null_sampled: OnceLock<Result<HeapDescriptor, Error>>,
    null_array: OnceLock<native_vk::graphics::GraphicsHeapBindingArray>,
}

struct Bindings {
    live: FastMap<Key, Weak<Bound>>,
    prune_at: usize,
}
impl Default for Bindings {
    fn default() -> Self {
        Self {
            live: FastMap::default(),
            prune_at: 128,
        }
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
                    Some((vk::ShaderStageFlags::from_raw(stage), b.binding, b.kind))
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
                .lock()
                .map_err(|_| Error::Invalid("heap material cache poisoned"))?;
            if let Some(bound) = cache.live.get(&key).and_then(Weak::upgrade) {
                ctx.heap_plans.hits.fetch_add(1, Ordering::Relaxed);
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
            super::material::products::fallback();
            self.snapshot(ctx, schema, rows, &live)?
        };
        // The native snapshot keeps the immutable heap/table storage. The
        // qualified Launch packet owns the exact descriptor targets.
        let bound = Arc::new(Bound::Heap(HeapBound { snapshot }));
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error::Invalid("heap material cache poisoned"))?;
        // Reconcile a parallel publisher before retaining a duplicate wrapper.
        if let Some(prior) = cache.live.get(&key).and_then(Weak::upgrade) {
            return Ok(prior);
        }
        cache.live.insert(key, Arc::downgrade(&bound));
        if cache.live.len() >= cache.prune_at {
            cache.live.retain(|key, entry| {
                entry.strong_count() != 0 && key.owners.iter().flatten().all(WeakMaterial::is_live)
            });
            cache.prune_at = cache.live.len().saturating_mul(2).max(128);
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
        if !self.vk.uses_resident_heap() {
            return Ok(None);
        }
        // A binding split between materials must retain the original joint
        // admission. It cannot be qualified as a complete independent product.
        let mut supplied = std::collections::BTreeSet::new();
        for material in materials.clone() {
            for &binding in material.binding_ids() {
                if !supplied.insert(binding) {
                    return Ok(None);
                }
            }
        }
        if supplied.len() != schema.len() || supplied.iter().any(|b| !schema.contains_key(b)) {
            return Ok(None);
        }
        let mut products = Vec::new();
        for material in materials {
            if material.binding_ids().is_empty() {
                continue;
            }
            let Some(product) = material.binding_product(ctx, self, schema, live)? else {
                return Ok(None);
            };
            products.push(product);
        }
        let result = ctx
            .renderer
            .graphics_heap_composed_snapshot(&self.vk, &products)
            .map_err(error)?;
        if result.is_some() {
            super::material::products::composed();
        }
        Ok(result)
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
                let bytes = ctx
                    .heap_plans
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

impl HeapPlans {
    fn note_snapshot(&self, rows: usize, capacity: u64, addressed: u64, bytes: u64) {
        let rows = self
            .descriptor_rows
            .fetch_add(rows as u64, Ordering::Relaxed)
            + rows as u64;
        let capacity = self.capacity_rows.fetch_add(capacity, Ordering::Relaxed) + capacity;
        let addressed = self.addressed_rows.fetch_add(addressed, Ordering::Relaxed) + addressed;
        let bytes = self.allocated_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let snapshots = self.snapshots.fetch_add(1, Ordering::Relaxed) + 1;
        if snapshots.is_power_of_two() {
            let hits = self.hits.load(Ordering::Relaxed);
            eprintln!(
                "nvn.graphics_heap snapshots={snapshots} reused={hits} written_rows={rows} capacity_rows={capacity} addressed_rows={addressed} snapshot_bytes={bytes}"
            );
        }
    }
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
