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
            let probe = diagnostics::Probe::begin();
            let resolved = plan
                .resolved
                .lock()
                .map_err(|_| Error::Invalid("ordered descriptor cache poisoned"))?
                .complete();
            if let Some(probe) = probe {
                probe.record(
                    self,
                    None,
                    resolved.as_ref(),
                    "complete-only",
                    if resolved.is_some() {
                        "lend"
                    } else {
                        "unavailable"
                    },
                );
            }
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
        let probe = diagnostics::Probe::begin();
        let mut cache = plan
            .resolved
            .lock()
            .map_err(|_| Error::Invalid("ordered descriptor cache poisoned"))?;
        let lookup = match cache.get(key) {
            linked::Lookup::Empty => "empty",
            linked::Lookup::Absent => "absent",
            linked::Lookup::Dead => "dead-weak",
            linked::Lookup::Hit(material, effects, retained) => {
                drop(cache);
                if let Some(probe) = probe {
                    probe.record(
                        self,
                        selected,
                        Some(&material),
                        if retained { "strong" } else { "weak" },
                        "exact-lend",
                    );
                }
                return Ok(Some(self.binding(material, effects, true)));
            }
        };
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
                            drop(cache);
                            if let Some(probe) = probe {
                                probe.record(self, selected, None, lookup, "cold-selected");
                            }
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
        let effects = linked::Effects {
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
        drop(cache);
        if let Some(probe) = probe {
            probe.record(
                self,
                selected,
                Some(&resolved.0),
                lookup,
                if reused { "complete-lend" } else { "build" },
            );
        }
        Ok(Some(self.binding(resolved.0, effects, reused)))
    }

    fn binding(
        &self,
        resolved: Arc<Material>,
        effects: linked::Effects,
        reused: bool,
    ) -> MaterialBinding {
        MaterialBinding {
            source: self.clone(),
            resolved: DescriptorMaterial(resolved),
            selected_surfaces: effects.surfaces,
            omitted_deferred: effects.omitted_deferred,
            reused,
        }
    }
}
