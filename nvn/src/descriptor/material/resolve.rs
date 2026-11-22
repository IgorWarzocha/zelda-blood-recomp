//! Resolve original operation-local choices; cold preparation remains optional
//! until the guest condition actually requires that body.
use super::*;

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
        // Exact optional ordinals are validated, unique and bounded above.
        // Equal cardinality therefore proves every original optional row.
        let complete = key.len() == plan.count;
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
            let mut descriptors = Vec::with_capacity(ordinals.len());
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
                Some(self.0.heap_arrays.clone()),
            );
            cache.insert(key, &material.0);
            (material, false)
        };
        if complete {
            cache.remember_complete(&resolved.0);
        }
        Ok(Some(MaterialBinding {
            source: self.clone(),
            resolved,
            omitted_deferred,
            reused,
        }))
    }
}
