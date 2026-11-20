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
/// preparation without importing CPU inputs or changing the accepted byte ledger.
pub trait SampledImage: Send + Sync {
    fn realize(&self, device: &mut Device) -> Result<TextureView, Error>;
}

/// One resolved logical material, for use by the same operation's encoder.
pub struct MaterialBinding {
    pub(crate) source: DescriptorMaterial,
    pub(crate) resolved: DescriptorMaterial,
}

impl MaterialBinding {
    pub fn material(&self) -> &DescriptorMaterial {
        &self.resolved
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
    deferred: Vec<usize>,
    eager: Vec<usize>,
    deferred_counts: BTreeMap<u32, usize>,
    sparse: BTreeSet<u32>,
    ordinals: Option<Box<[usize]>>,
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
        let mut deferred = Vec::new();
        let mut deferred_counts = BTreeMap::new();
        let mut eager = Vec::new();
        for (i, d) in descriptors.iter().enumerate() {
            if let DescriptorValue::DeferredSampled(_) = &d.value {
                deferred.push(i);
                *deferred_counts.entry(d.binding).or_default() += 1;
                continue;
            }
            match &d.value {
                DescriptorValue::Texture(view) | DescriptorValue::Combined(view, _) => {
                    textures.view(view, None, u32::MAX, view.info().aspects, d.write, false);
                    surfaces
                        .entry(view.surface().identity())
                        .and_modify(|(_, w): &mut (_, bool)| *w |= d.write)
                        .or_insert_with(|| (view.surface().clone(), d.write));
                }
                DescriptorValue::Buffer(range) => buffers.push(PhysicalUse {
                    range: range.clone(),
                    write: d.write,
                }),
                _ => {}
            }
        }
        if !deferred.is_empty() {
            eager.extend((0..descriptors.len()).filter(|i| deferred.binary_search(i).is_err()));
        }
        let mut surfaces: Vec<_> = surfaces.into_values().collect();
        surfaces.sort_unstable_by_key(|(_, w)| *w);
        let first_writer = surfaces.partition_point(|(_, w)| !w);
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
            surfaces: surfaces.into_iter().map(|(surface, _)| surface).collect(),
            first_writer,
            buffers,
            deferred,
            eager,
            deferred_counts,
            sparse,
            ordinals,
            resolved: Mutex::default(),
        }))
    }

    pub fn deferred_count(&self) -> usize {
        self.0.deferred.len()
    }

    pub fn texture_identity(&self, ordinal: usize) -> Option<u64> {
        let index = match &self.0.ordinals {
            None => ordinal,
            Some(ordinals) => ordinals.binary_search(&ordinal).ok()?,
        };
        match &self.0.descriptors.get(index)?.value {
            DescriptorValue::Texture(view) | DescriptorValue::Combined(view, _) => {
                Some(view.surface().identity())
            }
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
                .filter(|i| self.0.deferred.binary_search(i).is_ok())
                .collect(),
            None => self.0.deferred.clone(),
        };
        let mut cache = self
            .0
            .resolved
            .lock()
            .map_err(|_| Error::Invalid("deferred descriptor cache poisoned"))?;
        let resolved = if let Some(hit) = cache.get(&key).and_then(Weak::upgrade) {
            DescriptorMaterial(hit)
        } else {
            let mut left = self.0.deferred_counts.clone();
            let mut ordinals = self.0.eager.clone();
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
                        DescriptorValue::DeferredSampled(_) => {
                            Err(Error::Invalid("deferred writable descriptor"))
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
            material
        };
        Ok(MaterialBinding {
            source: self.clone(),
            resolved,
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
