//! Scalar admission for resolving immutable sampled choices under a GPU gate.
//! The original material retains the row proof; no descriptor is allocated here.
use super::*;
use ash::vk;

pub(super) struct Proof {
    device: Option<usize>,
    rows: Box<[Row]>,
}
struct Row {
    binding: u32,
    count: u32,
    end: u32,
    kinds: u32,
    heap_kinds: u32,
    optional: bool,
    null: bool,
}
pub(super) fn reserved_bytes(bindings: usize) -> usize {
    bindings * std::mem::size_of::<Row>()
}
fn kind(kind: vk::DescriptorType) -> u32 {
    1u32.checked_shl(kind.as_raw() as u32).unwrap_or(0)
}

impl DescriptorMaterial {
    fn predicate_proof(&self) -> Result<&Proof, &'static str> {
        self.predicate_ready()?;
        self.0
            .predicate
            .get_or_init(|| self.prove_predicate())
            .as_ref()
            .map_err(|e| *e)
    }

    fn prove_predicate(&self) -> Result<Proof, &'static str> {
        let mut rows: BTreeMap<_, _> = self
            .0
            .binding_ids
            .iter()
            .map(|&binding| {
                (
                    binding,
                    Row {
                        binding,
                        count: 0,
                        end: 0,
                        kinds: u32::MAX,
                        heap_kinds: u32::MAX,
                        optional: self.sparse(binding),
                        null: false,
                    },
                )
            })
            .collect();
        let mut device = None;
        let mut occupied = BTreeSet::new();
        // This exact original inventory is visited only once per immutable
        // material, including shared catalogue rows and mandatory exceptions.
        for descriptor in self.diagnostic_descriptors() {
            if !occupied.insert((descriptor.binding, descriptor.element)) {
                return Err("draw-descriptor-overlap");
            }
            let (owner, mut kinds, mut heap_kinds, null) = value(&descriptor.value)?;
            if let Some(owner) = owner {
                if device.is_some_and(|prior| prior != owner) {
                    return Err("draw-descriptor-device");
                }
                device = Some(owner);
            }
            if descriptor.write {
                let writable = kind(vk::DescriptorType::STORAGE_IMAGE)
                    | kind(vk::DescriptorType::STORAGE_BUFFER);
                kinds &= writable;
                heap_kinds &= writable;
            }
            let row = rows.get_mut(&descriptor.binding).unwrap();
            row.count = row.count.checked_add(1).ok_or("draw-descriptor-count")?;
            row.end = row.end.max(
                descriptor
                    .element
                    .checked_add(1)
                    .ok_or("draw-descriptor-count")?,
            );
            row.kinds &= kinds;
            row.heap_kinds &= heap_kinds;
            row.optional |= matches!(&descriptor.value, DescriptorValue::OrderedSampled(_));
            row.null |= null;
        }
        Ok(Proof {
            device,
            rows: rows.into_values().collect(),
        })
    }
}

impl crate::Pipeline {
    pub(crate) fn predicate_materials(
        &self,
        materials: &[DescriptorMaterial],
        layout: Option<&crate::DescriptorLayout>,
    ) -> Result<(), &'static str> {
        let p = &self.0;
        if materials.len() > 8 {
            return Err("draw-material-count");
        }
        let live = if let Some(heap) = &p.heap {
            Some(
                layout
                    .ok_or("draw-descriptor-layout")?
                    .qualify(heap, &p.bindings)
                    .map_err(|_| "draw-descriptor-layout")?,
            )
        } else {
            None
        };
        let capacities = live.as_ref().map_or(&p.bindings, |live| &live.bindings);
        let mut supplied = BTreeSet::new();
        for material in materials {
            let proof = material.predicate_proof()?;
            if proof
                .device
                .is_some_and(|owner| owner != Arc::as_ptr(&p.ctx) as usize)
            {
                return Err("draw-descriptor-device");
            }
            for row in proof.rows.iter() {
                // Split suppliers need the ordinary joint row admission. A
                // per-material scalar count cannot prove disjoint elements.
                if !supplied.insert(row.binding) {
                    return Err("draw-split-binding");
                }
                let bound = p.bindings.get(&row.binding).ok_or("draw-descriptor-slot")?;
                let capacity = capacities
                    .get(&row.binding)
                    .ok_or("draw-descriptor-layout")?
                    .count;
                let kinds = if p.heap.is_some() {
                    row.heap_kinds
                } else {
                    row.kinds
                };
                if kinds & kind(bound.kind) == 0 || row.null && !p.ctx.caps.null_descriptor {
                    return Err("draw-descriptor-kind");
                }
                if row.end > capacity || row.count > capacity {
                    return Err("draw-descriptor-count");
                }
                if row.optional {
                    // Every valid qualifier selection is a subset of these
                    // existing rows. Omitted rows require the original sparse
                    // sampled-runtime contract, never a changed scalar schema.
                    if !bound.runtime
                        || bound.kind != vk::DescriptorType::SAMPLED_IMAGE
                        || p.heap.is_none() && !p.ctx.caps.partial_descriptors
                    {
                        return Err("draw-ordered-schema");
                    }
                } else if row.count == 0
                    || row.end != row.count
                    || row.count != capacity
                        && (p.heap.is_some() || !bound.runtime || !p.ctx.caps.partial_descriptors)
                {
                    return Err("draw-descriptor-prefix");
                }
            }
        }
        if supplied.len() != p.bindings.len() {
            return Err("draw-descriptor-missing");
        }
        Ok(())
    }
}

fn value(value: &DescriptorValue) -> Result<(Option<usize>, u32, u32, bool), &'static str> {
    use vk::DescriptorType as T;
    match value {
        DescriptorValue::Texture(view) | DescriptorValue::OrderedSampled(view) => {
            let mut kinds = 0;
            let mut heap_kinds = 0;
            for (index, usage, ty) in [
                (0, vk::ImageUsageFlags::SAMPLED, T::SAMPLED_IMAGE),
                (1, vk::ImageUsageFlags::STORAGE, T::STORAGE_IMAGE),
            ] {
                if view.info().usage.contains(usage) {
                    kinds |= kind(ty);
                }
                if view.0.heap[index].is_some() {
                    heap_kinds |= kind(ty);
                }
            }
            Ok((
                Some(Arc::as_ptr(&view.surface().0.ctx) as usize),
                kinds,
                heap_kinds,
                false,
            ))
        }
        DescriptorValue::Sampler(sampler) => Ok((
            Some(Arc::as_ptr(&sampler.0.ctx) as usize),
            kind(T::SAMPLER),
            if sampler.0.heap.is_some() {
                kind(T::SAMPLER)
            } else {
                0
            },
            false,
        )),
        DescriptorValue::Combined(view, sampler) => {
            if !Arc::ptr_eq(&view.surface().0.ctx, &sampler.0.ctx) {
                return Err("draw-descriptor-device");
            }
            let kinds = if view.info().usage.contains(vk::ImageUsageFlags::SAMPLED) {
                kind(T::COMBINED_IMAGE_SAMPLER)
            } else {
                0
            };
            Ok((Some(Arc::as_ptr(&sampler.0.ctx) as usize), kinds, 0, false))
        }
        DescriptorValue::Buffer(slice) => {
            let ctx = &slice.span.buffer.ctx;
            let mut heap_kinds = 0;
            for ty in [T::UNIFORM_BUFFER, T::STORAGE_BUFFER] {
                if ctx
                    .renderer
                    .validate_heap_buffer(ty, slice.address(), slice.size())
                    .is_ok()
                {
                    heap_kinds |= kind(ty);
                }
            }
            Ok((
                Some(Arc::as_ptr(ctx) as usize),
                kind(T::UNIFORM_BUFFER) | kind(T::STORAGE_BUFFER),
                heap_kinds,
                false,
            ))
        }
        DescriptorValue::NullSampledImage => {
            Ok((None, kind(T::SAMPLED_IMAGE), kind(T::SAMPLED_IMAGE), true))
        }
        DescriptorValue::DeferredSampled(_) => Err("deferred-material"),
    }
}
