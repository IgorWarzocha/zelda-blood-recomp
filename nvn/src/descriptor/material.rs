//! Immutable resource receipts shared by every pipeline using this material.
use super::{Descriptor, DescriptorValue};
use crate::{
    Device, Error, PhysicalUse, Surface, TextureAccess, TextureView,
    image_footprint::ImageFootprint,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, Weak},
};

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
    textures: Vec<TextureAccess>,
    texture_writers: Vec<usize>,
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
    deferred: usize,
    mandatory_surfaces: Arc<[Surface]>,
    resolved: Mutex<HashMap<Vec<usize>, Weak<Material>>>,
}

impl DescriptorMaterial {
    pub fn new(descriptors: Vec<Descriptor>) -> Self {
        Self::build(descriptors, BTreeSet::new(), None)
    }

    fn build(
        descriptors: Vec<Descriptor>,
        sparse: BTreeSet<u32>,
        ordinals: Option<Box<[usize]>>,
    ) -> Self {
        let mut textures = ImageFootprint::default();
        let mut surfaces = HashMap::new();
        let mut buffers = Vec::new();
        let mut slots = Vec::new();
        let mut counts = BTreeMap::new();
        let mut deferred = 0;
        for (i, d) in descriptors.iter().enumerate() {
            if matches!(
                d.value,
                DescriptorValue::OrderedSampled(_) | DescriptorValue::DeferredSampled(_)
            ) {
                slots.push(i);
                *counts.entry(d.binding).or_default() += 1;
                deferred += usize::from(matches!(d.value, DescriptorValue::DeferredSampled(_)));
            }
            match &d.value {
                DescriptorValue::Texture(view)
                | DescriptorValue::OrderedSampled(view)
                | DescriptorValue::Combined(view, _) => {
                    if !matches!(d.value, DescriptorValue::OrderedSampled(_)) || d.write {
                        textures.view(view, None, u32::MAX, view.info().aspects, d.write, false);
                    }
                    surfaces
                        .entry(view.surface().identity())
                        .and_modify(|(_, write, required): &mut (_, bool, bool)| {
                            *write |= d.write;
                            *required |= !matches!(d.value, DescriptorValue::OrderedSampled(_));
                        })
                        .or_insert_with(|| {
                            (
                                view.surface().clone(),
                                d.write,
                                !matches!(d.value, DescriptorValue::OrderedSampled(_)),
                            )
                        });
                }
                DescriptorValue::Buffer(range) => buffers.push(PhysicalUse {
                    range: range.clone(),
                    write: d.write,
                }),
                _ => {}
            }
        }
        let ordered = (!slots.is_empty()).then(|| {
            Box::new(Ordered {
                mandatory: (0..descriptors.len())
                    .filter(|i| slots.binary_search(i).is_err())
                    .collect(),
                slots,
                counts,
                deferred,
                mandatory_surfaces: surfaces
                    .values()
                    .filter_map(|(surface, write, required)| {
                        (*write || *required).then(|| surface.clone())
                    })
                    .collect(),
                resolved: Mutex::default(),
            })
        });
        let mut surfaces: Vec<_> = surfaces.into_values().collect();
        surfaces.sort_unstable_by_key(|(_, w, _)| *w);
        let first_writer = surfaces.partition_point(|(_, w, _)| !w);
        let textures = textures.finish();
        let texture_writers = textures
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.write.then_some(i))
            .collect();
        Self(Arc::new(Material {
            descriptors: descriptors.into_boxed_slice(),
            textures,
            texture_writers,
            surfaces: surfaces
                .into_iter()
                .map(|(surface, _, _)| surface)
                .collect(),
            first_writer,
            buffers,
            sparse,
            ordinals,
            ordered,
        }))
    }

    pub fn deferred_count(&self) -> usize {
        self.0.ordered.as_ref().map_or(0, |o| o.deferred)
    }

    pub fn ordered_count(&self) -> usize {
        self.0.ordered.as_ref().map_or(0, |o| o.slots.len())
    }

    pub fn texture_identity(&self, ordinal: usize) -> Option<u64> {
        let index = match &self.0.ordinals {
            None => ordinal,
            Some(ordinals) => ordinals.binary_search(&ordinal).ok()?,
        };
        match &self.0.descriptors.get(index)?.value {
            DescriptorValue::Texture(view)
            | DescriptorValue::OrderedSampled(view)
            | DescriptorValue::Combined(view, _) => Some(view.surface().identity()),
            _ => None,
        }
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
                || slots.last().is_some_and(|&i| i >= self.0.descriptors.len())
        }) {
            return Err(Error::Invalid("invalid ordered material slots"));
        }
        let key: Vec<_> = match selected {
            Some(slots) => slots
                .iter()
                .copied()
                .filter(|i| plan.slots.binary_search(i).is_ok())
                .collect(),
            None => plan.slots.clone(),
        };
        let omitted_deferred = plan.deferred
            - key
                .iter()
                .filter(|&&i| {
                    matches!(
                        self.0.descriptors[i].value,
                        DescriptorValue::DeferredSampled(_)
                    )
                })
                .count();
        let mut cache = plan
            .resolved
            .lock()
            .map_err(|_| Error::Invalid("ordered descriptor cache poisoned"))?;
        let (resolved, reused) = if let Some(hit) = cache.get(&key).and_then(Weak::upgrade) {
            (DescriptorMaterial(hit), true)
        } else {
            let mut left = plan.counts.clone();
            let mut ordinals = plan.mandatory.clone();
            ordinals.extend_from_slice(&key);
            ordinals.sort_unstable();
            let descriptors = ordinals
                .iter()
                .map(|&i| {
                    let d = &self.0.descriptors[i];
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
            let material = Self::build(descriptors, sparse, Some(ordinals.into_boxed_slice()));
            if cache.len() >= 32 {
                cache.retain(|_, entry| entry.strong_count() != 0);
            }
            cache.insert(key, Arc::downgrade(&material.0));
            (material, false)
        };
        Ok(MaterialBinding {
            source: self.clone(),
            resolved,
            omitted_deferred,
            reused,
        })
    }

    pub fn descriptors(&self) -> &[Descriptor] {
        &self.0.descriptors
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

    pub fn texture_accesses(&self) -> &[TextureAccess] {
        &self.0.textures
    }

    pub fn texture_writes(&self) -> impl ExactSizeIterator<Item = &TextureAccess> {
        self.0.texture_writers.iter().map(|&i| &self.0.textures[i])
    }

    pub(crate) fn surfaces(&self) -> &Arc<[Surface]> {
        &self.0.surfaces
    }

    pub(crate) fn mandatory_surfaces(&self) -> &Arc<[Surface]> {
        self.0
            .ordered
            .as_ref()
            .map_or(&self.0.surfaces, |o| &o.mandatory_surfaces)
    }

    pub fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.surfaces().iter().any(|surface| query.surface(surface))
            || self
                .buffers()
                .iter()
                .any(|input| input.range.referred_by(query))
            || self.0.ordered.as_ref().is_some_and(|ordered| {
                ordered
                    .slots
                    .iter()
                    .any(|&index| match &self.0.descriptors[index].value {
                        DescriptorValue::DeferredSampled(image) => query.storage(image.storage()),
                        _ => false,
                    })
            })
    }

    pub(crate) fn read_surfaces(&self) -> &[Surface] {
        &self.0.surfaces[..self.0.first_writer]
    }

    pub(crate) fn written_surfaces(&self) -> &[Surface] {
        &self.0.surfaces[self.0.first_writer..]
    }

    pub(crate) fn buffers(&self) -> &[PhysicalUse] {
        &self.0.buffers
    }
}
