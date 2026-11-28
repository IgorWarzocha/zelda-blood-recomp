//! Resolve original operation-local choices; cold preparation remains optional
//! until the guest condition actually requires that body.
use super::*;
use std::{
    collections::VecDeque,
    mem::{size_of, size_of_val},
    sync::{
        Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

impl DescriptorMaterial {
    pub fn resolve(
        &self,
        device: &mut Device,
        selected: Option<&[usize]>,
    ) -> Result<MaterialBinding, Error> {
        self.resolve_with(selected, |image| {
            image
                .ready_view()
                .map_or_else(|| image.realize(device).map(Some), |view| Ok(Some(view)))
        })?
        .ok_or(Error::Invalid(
            "required sampled realization is unavailable",
        ))
    }

    /// Lend the exact selected native product without realizing a cold image.
    /// Missing selection can only lend an already completed full product; it
    /// never constructs a full key or walks even an already-realized catalogue.
    /// An absent product or cold selected view is never cached as a rejection.
    pub fn resolve_ready(
        &self,
        selected: Option<&[usize]>,
    ) -> Result<Option<MaterialBinding>, Error> {
        if selected.is_none() {
            let plan = self
                .0
                .ordered
                .as_ref()
                .ok_or(Error::Invalid("material does not need ordered linking"))?;
            let resolved = plan
                .resolved
                .lock()
                .map_err(|_| Error::Invalid("ordered descriptor cache poisoned"))?
                .complete();
            return Ok(resolved.map(|material| MaterialBinding {
                source: self.clone(),
                resolved: DescriptorMaterial(material),
                selected_surfaces: None,
                omitted_deferred: 0,
                reused: true,
            }));
        }
        self.resolve_with(selected, |image| Ok(image.ready_view()))
    }

    fn resolve_with(
        &self,
        selected: Option<&[usize]>,
        mut view: impl FnMut(&Arc<dyn SampledImage>) -> Result<Option<TextureView>, Error>,
    ) -> Result<Option<MaterialBinding>, Error> {
        let plan = self
            .0
            .ordered
            .as_ref()
            .ok_or(Error::Invalid("material does not need ordered linking"))?;
        // No valid selected ordinal can equal usize::MAX. Empty selection
        // remains a distinct product, with no selected alias surfaces.
        if selected
            .and_then(|slots| slots.last())
            .is_some_and(|&i| i >= plan.logical_count)
        {
            return Err(Error::Invalid("invalid ordered material slots"));
        }
        let key = selected.unwrap_or(&[usize::MAX]);
        let mut cache = plan
            .resolved
            .lock()
            .map_err(|_| Error::Invalid("ordered descriptor cache poisoned"))?;
        if let Some((material, effects)) = cache.get(key) {
            return Ok(Some(self.binding(material, effects, true)));
        }
        if selected.is_some_and(|slots| slots.windows(2).any(|w| w[0] >= w[1])) {
            return Err(Error::Invalid("invalid ordered material slots"));
        }
        let optional: Vec<_> = match selected {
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
        // Exact optional ordinals are validated, unique and bounded above.
        // Equal cardinality therefore proves every original optional row.
        let complete = optional.len() == plan.count;
        let whole = complete.then(|| cache.complete()).flatten();
        let reused = whole.is_some();
        let (resolved, omitted_deferred) = if let Some(material) = whole {
            (DescriptorMaterial(material), 0)
        } else {
            let mut left = plan.counts.clone();
            let mut ordinals = plan.mandatory.clone();
            ordinals.extend_from_slice(&optional);
            ordinals.sort_unstable();
            let mut descriptors = Vec::with_capacity(ordinals.len());
            let mut omitted_deferred = plan.deferred;
            for &ordinal in &ordinals {
                let mut descriptor = self
                    .logical(ordinal)
                    .ok_or(Error::Invalid("missing selected material row"))?;
                let replacement = match &descriptor.value {
                    DescriptorValue::DeferredSampled(image) if !descriptor.write => {
                        let Some(view) = view(image)? else {
                            return Ok(None);
                        };
                        *left.get_mut(&descriptor.binding).unwrap() -= 1;
                        omitted_deferred -= 1;
                        Some(DescriptorValue::Texture(view))
                    }
                    DescriptorValue::OrderedSampled(view) if !descriptor.write => {
                        *left.get_mut(&descriptor.binding).unwrap() -= 1;
                        Some(DescriptorValue::Texture(view.clone()))
                    }
                    DescriptorValue::DeferredSampled(_) | DescriptorValue::OrderedSampled(_) => {
                        return Err(Error::Invalid("ordered writable descriptor"));
                    }
                    _ => None,
                };
                if let Some(value) = replacement {
                    descriptor.value = value;
                }
                descriptors.push(descriptor);
            }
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
                Some(&self.0),
            );
            // Only fully resolved products may enter either the exact lookup
            // or the complete nomination. Consumers bind the selected rows
            // without requalifying the ordered material's catalogue.
            if material.0.ordered.is_some() {
                return Err(Error::Invalid(
                    "ordered material resolution left unresolved rows",
                ));
            }
            (material, omitted_deferred)
        };
        if complete {
            cache.remember_complete(&resolved.0);
        }
        let effects = Effects {
            surfaces: selected.map(|slots| {
                let mut ids: Vec<_> = slots
                    .iter()
                    .filter_map(|&ordinal| resolved.texture_identity(ordinal))
                    .collect();
                ids.sort_unstable();
                ids.dedup();
                ids.into()
            }),
            omitted_deferred,
        };
        cache.insert(key, &resolved.0, effects.clone());
        Ok(Some(self.binding(resolved.0, effects, reused)))
    }

    fn binding(&self, resolved: Arc<Material>, effects: Effects, reused: bool) -> MaterialBinding {
        MaterialBinding {
            source: self.clone(),
            resolved: DescriptorMaterial(resolved),
            selected_surfaces: effects.surfaces,
            omitted_deferred: effects.omitted_deferred,
            reused,
        }
    }
}

const LOCAL_BYTES: usize = 16 * 1024 * 1024;
const TOTAL_BYTES: usize = 256 * 1024 * 1024;
static RETAINED_BYTES: AtomicUsize = AtomicUsize::new(0);
static RETENTIONS: AtomicU64 = AtomicU64::new(0);

struct Retained {
    _material: Arc<Material>,
    bytes: usize,
}

impl Drop for Retained {
    fn drop(&mut self) {
        RETAINED_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Entry {
    material: Weak<Material>,
    effects: Effects,
    retained: Option<Retained>,
    referenced: bool,
    queued: bool,
}

#[derive(Clone)]
struct Effects {
    surfaces: Option<Arc<[u64]>>,
    omitted_deferred: usize,
}

/// An exact selection belongs to its immutable logical material, not the
/// lifetime of one linked command buffer. In-flight users remain weak-cache
/// hits after bounded retained ownership is evicted.
#[derive(Default)]
pub(super) struct Selections {
    // A successful complete resolution belongs to this exact original material.
    // This nomination never extends native image or selection retention.
    complete: Weak<Material>,
    entries: HashMap<Arc<[usize]>, Entry>,
    order: VecDeque<Arc<[usize]>>,
    bytes: usize,
    next_cleanup: usize,
}

impl Selections {
    fn complete(&self) -> Option<Arc<Material>> {
        self.complete.upgrade()
    }

    fn remember_complete(&mut self, material: &Arc<Material>) {
        self.complete = Arc::downgrade(material);
    }

    fn get(&mut self, key: &[usize]) -> Option<(Arc<Material>, Effects)> {
        let entry = self.entries.get_mut(key)?;
        let material = entry.material.upgrade()?;
        let effects = entry.effects.clone();
        entry.referenced = true;
        if entry.retained.is_none() {
            self.keep(key, &material);
        }
        Some((material, effects))
    }

    fn insert(&mut self, key: &[usize], material: &Arc<Material>, effects: Effects) {
        if self.entries.len() >= self.next_cleanup.max(32) {
            self.entries
                .retain(|_, entry| entry.material.strong_count() != 0);
            self.order
                .retain(|key| self.entries.get(key).is_some_and(|entry| entry.queued));
            self.next_cleanup = self.entries.len().saturating_mul(2).max(32);
        }
        let key: Arc<[usize]> = key.into();
        let old = self.entries.insert(
            key.clone(),
            Entry {
                material: Arc::downgrade(material),
                effects,
                retained: None,
                referenced: true,
                queued: false,
            },
        );
        // Insertion follows a failed weak upgrade: a live retained entry
        // can't be replaced, nor can it still be in the clock.
        debug_assert!(old.is_none_or(|entry| entry.retained.is_none() && !entry.queued));
        self.keep(&key, material);
    }

    fn keep(&mut self, key: &[usize], material: &Arc<Material>) {
        let effects = &self.entries.get(key).unwrap().effects;
        let bytes = charge(material)
            + size_of_val(key)
            + 2 * size_of::<usize>()
            + size_of::<Entry>()
            + 2 * size_of::<Arc<[usize]>>()
            + effects
                .surfaces
                .as_deref()
                .map_or(0, |ids| size_of_val(ids) + 2 * size_of::<usize>());
        if bytes > LOCAL_BYTES {
            return;
        }
        while self.bytes + bytes > LOCAL_BYTES {
            if !self.evict() {
                return;
            }
        }
        while RETAINED_BYTES
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current
                    .checked_add(bytes)
                    .filter(|next| *next <= TOTAL_BYTES)
            })
            .is_err()
        {
            if !self.evict() {
                return;
            }
        }
        self.bytes += bytes;
        let retained_key = self.entries.get_key_value(key).unwrap().0.clone();
        let entry = self.entries.get_mut(key).unwrap();
        entry.retained = Some(Retained {
            _material: material.clone(),
            bytes,
        });
        entry.referenced = true;
        if !entry.queued {
            entry.queued = true;
            self.order.push_back(retained_key);
        }
        let count = RETENTIONS.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: retained exact linked materials admissions={count} live_charge_bytes={} local_charge_bytes={}; logical owner and selected ordinals unchanged",
                RETAINED_BYTES.load(Ordering::Relaxed),
                self.bytes,
            );
        }
    }

    fn evict(&mut self) -> bool {
        // Second chance uses original shared keys. Each pressure decision is
        // amortised over admissions/hits instead of scanning all live products
        // to rediscover the oldest one for every eviction.
        while let Some(key) = self.order.pop_front() {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            let Some(retained) = &entry.retained else {
                entry.queued = false;
                continue;
            };
            if std::mem::take(&mut entry.referenced) {
                self.order.push_back(key);
                continue;
            }
            self.bytes -= retained.bytes;
            entry.retained = None;
            entry.queued = false;
            return true;
        }
        false
    }
}

/// Charge the resolved product's own concrete arrays, including spare Vec
/// capacity and a conservative sparse-tree allowance. Catalogue alternatives
/// and referenced images/buffers are shared source owners, not new allocations.
/// This child contains no ordered groups and cannot retain its logical parent.
fn charge(material: &Material) -> usize {
    size_of::<Material>()
        + 4 * size_of::<usize>()
        + size_of_val(material.descriptors.as_ref())
        + size_of_val(material.binding_ids.as_ref())
        + size_of_val(material.samplers.as_ref())
        + size_of_val(material.arrays.as_ref())
        + size_of_val(material.heap_arrays.as_ref())
        + material.textures.retained_bytes()
        + size_of_val(material.surfaces.as_ref())
        + material.buffers.metadata_bytes()
        + material.sparse.len() * 64
        + material
            .ordinals
            .as_ref()
            .map_or(0, |values| size_of_val(values.as_ref()))
}
