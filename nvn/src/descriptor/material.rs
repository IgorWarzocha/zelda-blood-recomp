//! Immutable resource receipts shared by every pipeline using this material.
use super::{Descriptor, DescriptorValue};
use crate::{
    Device, Error, PhysicalUse, Surface, TextureAccess, TextureView,
    image_footprint::ImageFootprint,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex},
};
mod arrays;
mod charge;
mod effects;
mod footprint;
mod heap;
mod inputs;
mod linked;
mod plan;
mod predicate;
pub(super) mod products;
mod sampled;
mod samplers;
pub use arrays::{SampledArray, SampledBinding, SampledPage};
pub use heap::SampledArrayOwner;
pub use sampled::{SampledGroup, SampledRow, SampledRows};
pub use samplers::{SamplerArray, SamplerGroup};

/// A checked sampled view whose backing can be realized during ordered alias
/// preparation from retained inputs without reading guest CPU memory or
/// changing the accepted byte ledger.
pub trait SampledImage: Send + Sync {
    fn realize(&self, device: &mut Device) -> Result<TextureView, Error>;
    fn storage(&self) -> crate::ImageStorage;
}

/// One resolved logical material, for use by the same operation's encoder.
pub struct MaterialBinding {
    pub(crate) source: DescriptorMaterial,
    pub(crate) resolved: DescriptorMaterial,
    omitted_deferred: usize,
    reused: bool,
}

impl MaterialBinding {
    pub fn material(&self) -> &DescriptorMaterial {
        &self.resolved
    }

    pub fn omitted_deferred(&self) -> usize {
        self.omitted_deferred
    }

    pub fn reused(&self) -> bool {
        self.reused
    }
}

#[derive(Clone)]
pub struct DescriptorMaterial(Arc<Material>);

struct Material {
    descriptors: Box<[Descriptor]>,
    binding_ids: Box<[u32]>,
    logical_count: usize,
    products: products::Products,
    measurement: std::sync::OnceLock<charge::Measurement>,
    predicate: std::sync::OnceLock<Result<predicate::Proof, &'static str>>,
    samplers: Box<[SamplerGroup]>,
    arrays: Box<[SampledBinding]>,
    heap_arrays: heap::Arrays,
    textures: effects::Effects,
    surfaces: Arc<[Surface]>,
    first_writer: usize,
    buffers: Vec<PhysicalUse>,
    sparse: BTreeSet<u32>,
    ordinals: Option<Box<[usize]>>,
    ordered: Option<Box<Ordered>>,
}

struct Ordered {
    slots: Vec<usize>,
    mandatory: Vec<usize>,
    counts: BTreeMap<u32, usize>,
    groups: Box<[SampledGroup]>,
    logical_count: usize,
    count: usize,
    deferred: usize,
    read_only: bool,
    mandatory_surfaces: Arc<[Surface]>,
    resolved: Mutex<linked::Selections>,
}

impl DescriptorMaterial {
    pub fn deferred_count(&self) -> usize {
        self.0.ordered.as_ref().map_or(0, |o| o.deferred)
    }

    pub fn ordered_count(&self) -> usize {
        self.0.ordered.as_ref().map_or(0, |o| o.count)
    }

    /// Ordered selection may lend only existing immutable sampled views under
    /// a GPU predicate. Realizing a deferred image can fault on a skipped body.
    pub(crate) fn predicate_ready(&self) -> Result<(), &'static str> {
        if self.deferred_count() != 0 {
            return Err("deferred-material");
        }
        if self
            .0
            .ordered
            .as_ref()
            .is_some_and(|ordered| !ordered.read_only)
        {
            return Err("writable-ordered-material");
        }
        Ok(())
    }

    pub fn texture_identity(&self, ordinal: usize) -> Option<u64> {
        if let Some(descriptor) = self.concrete(ordinal) {
            return match &descriptor.value {
                DescriptorValue::Texture(view)
                | DescriptorValue::OrderedSampled(view)
                | DescriptorValue::Combined(view, _) => Some(view.surface().identity()),
                _ => None,
            };
        }
        if let Some(view) = self.0.arrays.iter().find_map(|g| g.get(ordinal)) {
            return Some(view.surface().identity());
        }
        match self.0.ordered.as_ref()?.group(ordinal)?.lookup(ordinal)?.1 {
            SampledRow::Ready(view) => Some(view.surface().identity()),
            SampledRow::Captured(_) => None,
        }
    }

    fn concrete(&self, ordinal: usize) -> Option<&Descriptor> {
        let index = match &self.0.ordinals {
            None => ordinal,
            Some(ordinals) => ordinals.binary_search(&ordinal).ok()?,
        };
        self.0.descriptors.get(index)
    }

    fn logical(&self, ordinal: usize) -> Option<Descriptor> {
        if let Some(d) = self.concrete(ordinal) {
            return Some(d.clone());
        }
        if let Some(group) = self
            .0
            .samplers
            .iter()
            .find(|g| g.range().contains(&ordinal))
        {
            return group.descriptors().nth(ordinal - group.range().start);
        }
        if let Some(group) = self.0.arrays.iter().find(|g| g.range().contains(&ordinal)) {
            return group.logical(ordinal);
        }
        self.0.ordered.as_ref()?.group(ordinal)?.logical(ordinal)
    }

    pub(crate) fn sparse(&self, binding: u32) -> bool {
        self.0.sparse.contains(&binding)
    }

    pub fn resolve(
        &self,
        device: &mut Device,
        selected: Option<&[usize]>,
    ) -> Result<MaterialBinding, Error> {
        let plan = self
            .0
            .ordered
            .as_ref()
            .ok_or(Error::Invalid("material does not need ordered linking"))?;
        if selected.is_some_and(|slots| {
            slots.windows(2).any(|w| w[0] >= w[1])
                || slots.last().is_some_and(|&i| i >= plan.logical_count)
        }) {
            return Err(Error::Invalid("invalid ordered material slots"));
        }
        let key: Vec<_> = match selected {
            Some(slots) => slots
                .iter()
                .copied()
                .filter(|&i| plan.optional(i))
                .collect(),
            None => {
                let mut all = Vec::with_capacity(plan.count);
                all.extend_from_slice(&plan.slots);
                all.extend(plan.groups.iter().flat_map(SampledGroup::slots));
                all.sort_unstable();
                all
            }
        };
        let omitted_deferred = plan.deferred
            - key
                .iter()
                .filter(|&&i| {
                    self.concrete(i)
                        .is_some_and(|d| matches!(d.value, DescriptorValue::DeferredSampled(_)))
                        || plan
                            .group(i)
                            .and_then(|group| group.lookup(i))
                            .is_some_and(|(_, row)| matches!(row, SampledRow::Captured(_)))
                })
                .count();
        let mut cache = plan
            .resolved
            .lock()
            .map_err(|_| Error::Invalid("ordered descriptor cache poisoned"))?;
        let (resolved, reused) = if let Some(hit) = cache.get(&key) {
            (DescriptorMaterial(hit), true)
        } else {
            let mut left = plan.counts.clone();
            let mut ordinals = plan.mandatory.clone();
            ordinals.extend_from_slice(&key);
            ordinals.sort_unstable();
            let descriptors = ordinals
                .iter()
                .map(|&i| {
                    let Some(d) = self.concrete(i) else {
                        let group = plan
                            .group(i)
                            .ok_or(Error::Invalid("missing shared sampled group"))?;
                        *left.get_mut(&group.binding()).unwrap() -= 1;
                        return group.resolve(i, device);
                    };
                    match &d.value {
                        DescriptorValue::DeferredSampled(image) if !d.write => {
                            *left.get_mut(&d.binding).unwrap() -= 1;
                            Ok(Descriptor {
                                value: DescriptorValue::Texture(image.realize(device)?),
                                ..d.clone()
                            })
                        }
                        DescriptorValue::OrderedSampled(view) if !d.write => {
                            *left.get_mut(&d.binding).unwrap() -= 1;
                            Ok(Descriptor {
                                value: DescriptorValue::Texture(view.clone()),
                                ..d.clone()
                            })
                        }
                        DescriptorValue::DeferredSampled(_)
                        | DescriptorValue::OrderedSampled(_) => {
                            Err(Error::Invalid("ordered writable descriptor"))
                        }
                        _ => Ok(d.clone()),
                    }
                })
                .collect::<Result<_, _>>()?;
            let sparse = left
                .into_iter()
                .filter_map(|(binding, n)| (n != 0).then_some(binding))
                .collect();
            let material = Self::build(
                descriptors,
                sparse,
                Some(ordinals.into_boxed_slice()),
                Vec::new(),
                self.0.samplers.to_vec(),
                self.0.arrays.to_vec(),
                Some(self.0.heap_arrays.clone()),
            );
            cache.insert(key, &material.0);
            (material, false)
        };
        Ok(MaterialBinding {
            source: self.clone(),
            resolved,
            omitted_deferred,
            reused,
        })
    }

    /// Concrete rows. Original complete arrays remain in their typed groups.
    pub fn descriptors(&self) -> &[Descriptor] {
        debug_assert!(
            self.0
                .ordered
                .as_ref()
                .is_none_or(|ordered| ordered.groups.is_empty())
        );
        &self.0.descriptors
    }

    pub fn sampler_groups(&self) -> &[SamplerGroup] {
        &self.0.samplers
    }

    pub(crate) fn sampled_arrays(&self) -> &[SampledBinding] {
        &self.0.arrays
    }

    pub(crate) fn fallback_descriptors(&self) -> impl Iterator<Item = Descriptor> + '_ {
        self.0
            .descriptors
            .iter()
            .cloned()
            .chain(self.0.samplers.iter().flat_map(SamplerGroup::descriptors))
            .chain(self.0.arrays.iter().flat_map(SampledBinding::descriptors))
    }

    pub fn descriptor_count(&self) -> usize {
        self.0.logical_count
    }

    pub(crate) fn diagnostic_descriptors(&self) -> impl Iterator<Item = Descriptor> + '_ {
        let mut logical = 0..self.descriptor_count();
        let mut concrete = self
            .0
            .descriptors
            .iter()
            .enumerate()
            .map(|(i, d)| (self.0.ordinals.as_ref().map_or(i, |all| all[i]), d.clone()))
            .peekable();
        let mut samplers = self
            .0
            .samplers
            .iter()
            .flat_map(|g| {
                g.descriptors()
                    .enumerate()
                    .map(|(i, d)| (g.range().start + i, d))
            })
            .peekable();
        let mut arrays = self
            .0
            .arrays
            .iter()
            .flat_map(|g| {
                g.descriptors()
                    .enumerate()
                    .map(|(i, d)| (g.range().start + i, d))
            })
            .peekable();
        std::iter::from_fn(move || {
            if self.0.ordered.is_some() {
                return logical.find_map(|i| self.logical(i));
            }
            let next = [
                concrete.peek().map(|r| (r.0, 0)),
                samplers.peek().map(|r| (r.0, 1)),
                arrays.peek().map(|r| (r.0, 2)),
            ]
            .into_iter()
            .flatten()
            .min()?
            .1;
            match next {
                0 => concrete.next(),
                1 => samplers.next(),
                _ => arrays.next(),
            }
            .map(|(_, d)| d)
        })
    }

    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub fn lifetime_key(&self) -> (usize, std::sync::Weak<dyn Send + Sync>) {
        (
            self.identity(),
            Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }

    pub fn texture_accesses(&self) -> impl ExactSizeIterator<Item = &TextureAccess> + Clone {
        arrays::Accesses::new(&self.0)
    }

    pub fn texture_writes(&self) -> impl ExactSizeIterator<Item = &TextureAccess> + Clone {
        self.0.textures.iter(true)
    }

    pub(crate) fn surfaces(&self) -> &Arc<[Surface]> {
        &self.0.surfaces
    }

    pub(crate) fn import_surfaces(&self) -> impl Iterator<Item = &Arc<[Surface]>> {
        std::iter::once(self.surfaces())
            .chain(self.0.arrays.iter().map(SampledBinding::surfaces))
            .chain(
                self.0
                    .ordered
                    .iter()
                    .flat_map(|ordered| ordered.groups.iter().map(SampledGroup::surfaces)),
            )
    }

    pub(crate) fn mandatory_surfaces(&self) -> impl Iterator<Item = &Arc<[Surface]>> {
        std::iter::once(
            self.0
                .ordered
                .as_ref()
                .map_or(&self.0.surfaces, |o| &o.mandatory_surfaces),
        )
        .chain(self.0.arrays.iter().map(SampledBinding::surfaces))
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.surfaces().iter().any(|surface| query.surface(surface))
            || self.0.arrays.iter().any(|array| {
                array
                    .surfaces()
                    .iter()
                    .any(|surface| query.surface(surface))
            })
            || self
                .buffers()
                .iter()
                .any(|input| input.range.referred_by(query))
            || self.0.ordered.as_ref().is_some_and(|ordered| {
                ordered.slots.iter().any(|&index| {
                    match self.concrete(index).map(|descriptor| &descriptor.value) {
                        Some(DescriptorValue::DeferredSampled(image)) => {
                            query.storage(image.storage())
                        }
                        _ => false,
                    }
                }) || ordered.groups.iter().any(|group| group.refers_to(query))
            })
    }

    pub(crate) fn read_surfaces(&self) -> impl Iterator<Item = &Surface> {
        self.0.surfaces[..self.0.first_writer].iter().chain(
            self.0
                .arrays
                .iter()
                .flat_map(|array| array.surfaces().iter()),
        )
    }

    pub(crate) fn written_surfaces(&self) -> &[Surface] {
        &self.0.surfaces[self.0.first_writer..]
    }

    pub(crate) fn buffers(&self) -> &[PhysicalUse] {
        &self.0.buffers
    }
}

impl Ordered {
    fn group(&self, ordinal: usize) -> Option<&SampledGroup> {
        self.groups
            .get(self.groups.partition_point(|g| g.range().end <= ordinal))
            .filter(|g| g.range().contains(&ordinal))
    }

    fn optional(&self, ordinal: usize) -> bool {
        self.slots.binary_search(&ordinal).is_ok()
            || self
                .group(ordinal)
                .is_some_and(|g| g.lookup(ordinal).is_some())
    }
}
