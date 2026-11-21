//! Retained heap schema and immutable, operation-local material snapshots.
use super::*;
use crate::BindingLayout;
use native_vk::graphics::{GraphicsHeapPlan, GraphicsHeapSnapshot, HeapDescriptor};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Default)]
pub(crate) struct HeapPlans {
    schemas: Mutex<HashMap<Vec<BindingLayout>, Weak<HeapPlan>>>,
    hits: AtomicU64,
    snapshots: AtomicU64,
    descriptor_rows: AtomicU64,
    capacity_rows: AtomicU64,
    addressed_rows: AtomicU64,
    allocated_bytes: AtomicU64,
}

pub(crate) struct HeapPlan {
    pub vk: GraphicsHeapPlan,
    cache: Mutex<HashMap<Key, Weak<Bound>>>,
    null_sampled: OnceLock<Result<HeapDescriptor, Error>>,
}

#[derive(Eq, PartialEq, Hash)]
struct Key {
    owners: [usize; 8],
    layouts: Arc<[BindingLayout]>,
}

pub(crate) struct HeapBound {
    pub snapshot: GraphicsHeapSnapshot,
    _materials: Arc<[DescriptorMaterial]>,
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
        });
        if cache.len() >= 256 && cache.len() % 64 == 0 {
            cache.retain(|_, p| p.strong_count() != 0);
        }
        cache.insert(key, Arc::downgrade(&plan));
        Ok(plan)
    }
}

impl HeapPlan {
    pub fn bind(
        &self,
        ctx: &Context,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: &Arc<[DescriptorMaterial]>,
        layouts: &Arc<[BindingLayout]>,
    ) -> Result<Arc<Bound>, Error> {
        let mut owners = [0; 8];
        if materials.len() > owners.len() {
            return Err(Error::Invalid("too many descriptor materials"));
        }
        for (owner, stage) in owners.iter_mut().zip(materials.iter()) {
            *owner = stage.identity();
        }
        let key = Key {
            owners,
            layouts: layouts.clone(),
        };
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error::Invalid("heap material cache poisoned"))?;
        if let Some(bound) = cache.get(&key).and_then(Weak::upgrade) {
            ctx.heap_plans.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(bound);
        }
        let snapshot = self.snapshot(ctx, schema, materials, layouts)?;
        let bound = Arc::new(Bound::Heap(HeapBound {
            snapshot,
            _materials: materials.clone(),
        }));
        if cache.len() >= 128 && cache.len() % 64 == 0 {
            cache.retain(|_, entry| entry.strong_count() != 0);
        }
        cache.insert(key, Arc::downgrade(&bound));
        Ok(bound)
    }

    fn snapshot(
        &self,
        ctx: &Context,
        schema: &BTreeMap<u32, BindingLayout>,
        materials: &[DescriptorMaterial],
        layouts: &[BindingLayout],
    ) -> Result<GraphicsHeapSnapshot, Error> {
        let mut capacities = BTreeMap::new();
        for row in layouts {
            let b = schema
                .get(&row.binding)
                .ok_or(Error::Invalid("heap layout has absent binding"))?;
            if b.kind != row.kind
                || b.stages != row.stages
                || b.runtime != row.runtime
                || row.count == 0
                || (!b.runtime && b.count != row.count)
                || capacities.insert(row.binding, row.count).is_some()
            {
                return Err(Error::Invalid("heap live layout does not match schema"));
            }
        }
        if capacities.len() != schema.len() {
            return Err(Error::Invalid("heap live layout omitted schema binding"));
        }
        let mut occupied = BTreeMap::<u32, (u32, u32, Option<usize>)>::new();
        let mut bytes = Vec::new();
        for (supplier, d) in materials
            .iter()
            .enumerate()
            .flat_map(|(i, m)| m.descriptors().iter().map(move |d| (i, d)))
        {
            let b = schema
                .get(&d.binding)
                .ok_or(Error::Invalid("heap descriptor has absent binding"))?;
            if d.element >= capacities[&d.binding] {
                return Err(Error::Invalid(
                    "descriptor exceeds live heap binding capacity",
                ));
            }
            let (count, end, owner) = occupied.entry(d.binding).or_insert((0, 0, Some(supplier)));
            if *owner != Some(supplier) {
                *owner = None;
            }
            *count += 1;
            *end = (*end).max(d.element + 1);
            bytes.push((d.binding, d.element, self.encode(ctx, b.kind, d)?));
        }
        let mut extents = Vec::with_capacity(capacities.len());
        for (binding, count) in &capacities {
            let b = &schema[binding];
            let sparse = materials.iter().any(|m| m.sparse(*binding));
            if sparse && (!b.runtime || b.kind != vk::DescriptorType::SAMPLED_IMAGE) {
                return Err(Error::Invalid(
                    "heap sparse material requires sampled runtime array",
                ));
            }
            let (written, end, _) = occupied.get(binding).copied().unwrap_or_default();
            if !sparse && written != *count {
                return Err(Error::Invalid(
                    "heap descriptor packet missing required entries",
                ));
            }
            // Ordered resolution proved the omitted ordinals unconsumed.
            // Preserve every supplied index; only its unconsumed trailing
            // capacity may be left outside this snapshot's physical span.
            extents.push((*binding, if sparse { end.max(1) } else { *count }));
        }
        let rows: Vec<_> = bytes
            .iter()
            .map(|(b, e, data)| (*b, *e, data.get()))
            .collect();
        let mut arrays = Vec::new();
        if self.vk.uses_resident_heap() {
            for (&binding, (_, _, owner)) in &occupied {
                // The same enumeration that admitted the descriptors records
                // their actual supplier. Multiple material suppliers deliberately
                // use a private combined table; no unrelated owner is nominated.
                let Some(supplier) = owner else { continue };
                if let Some(array) = materials[*supplier].heap_array(
                    binding,
                    capacities[&binding],
                    &ctx.renderer,
                    &self.vk,
                )? {
                    arrays.push((binding, array));
                }
            }
        }
        let snapshot = ctx
            .renderer
            .graphics_heap_snapshot(&self.vk, &extents, &rows, &arrays)
            .map_err(error)?;
        ctx.heap_plans.note_snapshot(
            rows.len(),
            capacities.values().map(|&n| u64::from(n)).sum(),
            extents.iter().map(|r| u64::from(r.1)).sum(),
            snapshot.allocation_bytes(),
        );
        Ok(snapshot)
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
                let bytes = unsafe {
                    ctx.renderer
                        .encode_heap_buffer(kind, slice.address(), slice.size())
                }
                .map_err(error)?;
                return Ok(Encoded::Owned(Box::new(bytes)));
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
    Owned(Box<HeapDescriptor>),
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
