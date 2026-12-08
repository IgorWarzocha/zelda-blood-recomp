use crate::{BindingLayout, Error, Pipeline, TextureView, context::Context};
use ash::vk;
use native_vk::graphics::{DirectHeapBinding, GraphicsHeapPlan, HeapDescriptor};
use platform::fast_hash::{FastHashMap, FastHashSet};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

pub(crate) mod sampler;
pub use sampler::{Sampler, SamplerOptions, SamplerViewDevice, SamplerViewRequirements};

/// Fixed-slot storage image binding for ABI v5 shaders whose `STORAGE_IMAGE`
/// binding is non-runtime (`runtime == false`). Sampled images and samplers
/// use the global direct descriptor heap.
#[derive(Clone)]
pub struct StorageImageBinding {
    pub binding: u32,
    pub element: u32,
    pub view: TextureView,
    pub write: bool,
    pub overwrite: bool,
}

#[derive(Clone, Default)]
pub struct ShaderPacket {
    /// Exact selected guest sources, absent outside bounded source diagnostics.
    pub diagnostic_sources: Option<Arc<[[u8; 32]]>>,
    pub roots: [u64; 8],
    /// Graphics reads a packed rate palette from the otherwise compute-only
    /// root lane. Even an all-zero operand must reach the shader.
    pub rate_palette_push: bool,
    /// Fixed storage-image bindings (empty for all sampled-only graphics/compute launches).
    pub storage_images: smallvec::SmallVec<[StorageImageBinding; 4]>,
    /// Any shader stage in this launch emits global memory writes (`STG`/`ATOM`)
    /// through the 1-level page table.
    pub global_writes: bool,
    /// True if any stage reads/writes storage buffers (SSBOs).
    pub storage_reads: bool,
    /// Transient `upload_arena` / `shader_data` slices retained until the GPU batch completes.
    pub retained: smallvec::SmallVec<[crate::PhysicalSlice; 4]>,
}

#[derive(Default)]
pub(crate) struct HeapPlans {
    schemas: Mutex<FastHashMap<Vec<BindingLayout>, Weak<HeapPlan>>>,
}

pub(crate) struct HeapPlan {
    pub vk: GraphicsHeapPlan,
    direct_bound: OnceLock<Arc<Bound>>,
}

pub(super) fn heap_error(e: native_vk::Error) -> Error {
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
            vk: ctx.renderer.graphics_heap_plan(&rows).map_err(heap_error)?,
            direct_bound: OnceLock::new(),
        });
        if cache.len() >= 256 && cache.len() % 64 == 0 {
            cache.retain(|_, p| p.strong_count() != 0);
        }
        cache.insert(key, Arc::downgrade(&plan));
        Ok(plan)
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
                    .map_err(heap_error)?,
                );
            }
        }
    }
    Ok(bytes)
}

pub(crate) enum Bound {
    DirectHeap(Arc<HeapPlan>),
    IndirectHeap(DirectHeapBinding),
    Set(SetBound),
}

impl Bound {
    pub(crate) fn resident_heap_identity(&self) -> Option<usize> {
        match self {
            Self::DirectHeap(plan) => plan.vk.resident_heap_identity(),
            Self::IndirectHeap(binding) => Some(binding.resident_heap_identity()),
            Self::Set(_) => None,
        }
    }
}

pub(crate) struct SetBound {
    ctx: Arc<Context>,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
    _views: smallvec::SmallVec<[TextureView; 4]>,
}

impl Drop for SetBound {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_descriptor_pool(self.pool, None) }
    }
}

impl Pipeline {
    pub(crate) fn bind(
        &self,
        storage_images: &[StorageImageBinding],
    ) -> Result<Option<Arc<Bound>>, Error> {
        let p = &self.0;
        let ctx = &p.ctx;
        if let Some(plan) = &p.heap {
            if !plan.vk.has_indirect_bindings() {
                if !storage_images.is_empty() {
                    return Err(Error::Invalid(
                        "unexpected storage image on pure-direct heap pipeline",
                    ));
                }
                let bound = plan
                    .direct_bound
                    .get_or_init(|| Arc::new(Bound::DirectHeap(plan.clone())))
                    .clone();
                return Ok(Some(bound));
            }
            let mut rows = Vec::with_capacity(storage_images.len());
            for entry in storage_images {
                let slot = p
                    .bindings
                    .get(&entry.binding)
                    .ok_or(Error::Invalid("absent storage image descriptor slot"))?;
                if slot.kind != vk::DescriptorType::STORAGE_IMAGE
                    || slot.runtime
                    || entry.element >= slot.count
                {
                    return Err(Error::Invalid("storage image slot mismatch"));
                }
                if !Arc::ptr_eq(ctx, &entry.view.surface().0.ctx) {
                    return Err(Error::WrongDevice);
                }
                let desc = entry.view.0.heap[1]
                    .as_ref()
                    .ok_or(Error::Invalid("storage image view lacks heap descriptor"))?;
                rows.push((entry.binding, entry.element, desc));
            }
            let binding = ctx
                .renderer
                .direct_heap_binding(&plan.vk, &rows)
                .map_err(heap_error)?;
            return Ok(Some(Arc::new(Bound::IndirectHeap(binding))));
        }

        if storage_images.is_empty() && p.bindings.is_empty() {
            return Ok(None);
        }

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
            _views: storage_images.iter().map(|s| s.view.clone()).collect(),
        };
        let layouts = [p.set];
        bound.set = unsafe {
            ctx.vk.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&layouts),
            )
        }?[0];
        let mut images = Vec::with_capacity(storage_images.len());
        let mut used = FastHashSet::default();
        let mut occupied = FastHashMap::<u32, (u32, u32)>::default();
        for entry in storage_images {
            let b = p
                .bindings
                .get(&entry.binding)
                .ok_or(Error::Invalid("absent descriptor slot"))?;
            if b.kind != vk::DescriptorType::STORAGE_IMAGE
                || entry.element >= b.count
                || !used.insert((entry.binding, entry.element))
            {
                return Err(Error::Invalid("descriptor array element"));
            }
            if !entry
                .view
                .info()
                .usage
                .contains(vk::ImageUsageFlags::STORAGE)
            {
                return Err(Error::Invalid("descriptor view usage"));
            }
            if !Arc::ptr_eq(ctx, &entry.view.surface().0.ctx) {
                return Err(Error::WrongDevice);
            }
            let (n, end) = occupied.entry(entry.binding).or_default();
            *n += 1;
            *end = (*end).max(entry.element + 1);
            images.push(
                vk::DescriptorImageInfo::default()
                    .image_layout(vk::ImageLayout::GENERAL)
                    .image_view(entry.view.0.handle),
            );
        }
        for b in p.bindings.values() {
            let (n, end) = occupied.get(&b.binding).copied().unwrap_or_default();
            if n == 0 || end != n || n != b.count {
                return Err(Error::Invalid("descriptor packet missing bound prefix"));
            }
        }
        let writes = storage_images
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(bound.set)
                    .dst_binding(entry.binding)
                    .dst_array_element(entry.element)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&images[i..=i])
            })
            .collect::<Vec<_>>();
        unsafe { ctx.vk.update_descriptor_sets(&writes, &[]) };
        Ok(Some(Arc::new(Bound::Set(bound))))
    }
}
