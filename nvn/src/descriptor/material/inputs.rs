//! Construct native material inputs once, retaining original binding arrays.
use super::*;
use ash::vk;

impl DescriptorMaterial {
    /// The caller proved that this invocation writes all texels in this
    /// storage view without reading its old contents. Leave unrelated reads,
    /// bindings, and the actual dispatch intact.
    pub fn with_storage_overwrite(&self, output: &TextureView) -> Option<Self> {
        if self.0.ordered.is_some() || !self.0.arrays.is_empty() {
            return None;
        }
        let mut found = false;
        for descriptor in &self.0.descriptors {
            let view = match &descriptor.value {
                DescriptorValue::Texture(view) | DescriptorValue::Combined(view, _) => view,
                _ => continue,
            };
            if view.surface().identity() == output.surface().identity() {
                if found
                    || !view.same_view(output)
                    || !descriptor.write
                    || !view.info().usage.contains(vk::ImageUsageFlags::STORAGE)
                {
                    return None;
                }
                found = true;
            }
        }
        if !found {
            return None;
        }
        let mut qualified = self
            .with_replaced_descriptors(self.0.descriptors.to_vec())
            .ok()?;
        Arc::get_mut(&mut qualified.0)?
            .textures
            .discard_previous(output)
            .then_some(qualified)
    }

    pub fn new(descriptors: Vec<Descriptor>) -> Self {
        Self::build(
            descriptors,
            BTreeSet::new(),
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
        )
    }

    pub fn with_sampled_groups(
        descriptors: Vec<(usize, Descriptor)>,
        groups: Vec<SampledGroup>,
    ) -> Result<Self, Error> {
        Self::with_binding_arrays(descriptors, groups, Vec::new())
    }

    pub fn with_binding_arrays(
        descriptors: Vec<(usize, Descriptor)>,
        groups: Vec<SampledGroup>,
        samplers: Vec<SamplerGroup>,
    ) -> Result<Self, Error> {
        Self::with_complete_arrays(descriptors, groups, samplers, Vec::new())
    }

    pub fn with_complete_arrays(
        descriptors: Vec<(usize, Descriptor)>,
        groups: Vec<SampledGroup>,
        samplers: Vec<SamplerGroup>,
        arrays: Vec<SampledBinding>,
    ) -> Result<Self, Error> {
        let count = groups
            .iter()
            .try_fold(descriptors.len(), |n, group| n.checked_add(group.count()))
            .and_then(|n| samplers.iter().try_fold(n, |n, g| n.checked_add(g.count())))
            .and_then(|n| arrays.iter().try_fold(n, |n, g| n.checked_add(g.count())))
            .ok_or(Error::Invalid("sampled material count overflow"))?;
        if arrays
            .windows(2)
            .any(|w| w[0].range().end > w[1].range().start)
            || arrays.last().is_some_and(|a| a.range().end > count)
            || arrays.iter().any(|array| {
                let r = array.range();
                groups
                    .iter()
                    .map(SampledGroup::range)
                    .chain(samplers.iter().map(SamplerGroup::range))
                    .any(|g| r.start < g.end && g.start < r.end)
                    || descriptors.iter().any(|(i, _)| r.contains(i))
            })
        {
            return Err(Error::Invalid("invalid complete sampled array placement"));
        }
        if samplers
            .windows(2)
            .any(|w| w[0].range().end > w[1].range().start)
            || samplers.last().is_some_and(|g| g.range().end > count)
            || samplers.iter().any(|s| {
                let r = s.range();
                groups
                    .iter()
                    .any(|g| r.start < g.range().end && g.range().start < r.end)
                    || descriptors.iter().any(|(i, _)| r.contains(i))
            })
        {
            return Err(Error::Invalid("invalid original sampler array placement"));
        }
        if groups
            .windows(2)
            .any(|w| w[0].range().end > w[1].range().start)
            || groups.last().is_some_and(|g| g.range().end > count)
            || descriptors.windows(2).any(|w| w[0].0 >= w[1].0)
            || descriptors.last().is_some_and(|entry| entry.0 >= count)
            || descriptors.iter().any(|(i, descriptor)| {
                let index = groups.partition_point(|g| g.range().end <= *i);
                groups.get(index).is_some_and(|group| {
                    group.range().contains(i)
                        && (group.lookup(*i).is_some()
                            || descriptor.write
                            || descriptor.binding != group.binding()
                            || descriptor.element as usize != *i - group.range().start
                            || !matches!(descriptor.value, DescriptorValue::Texture(_)))
                })
            })
        {
            return Err(Error::Invalid("invalid shared sampled material placement"));
        }
        let (ordinals, descriptors): (Vec<_>, Vec<_>) = descriptors.into_iter().unzip();
        Ok(Self::build(
            descriptors,
            BTreeSet::new(),
            Some(ordinals.into_boxed_slice()),
            groups,
            samplers,
            arrays,
            None,
        ))
    }

    /// Replace concrete image operands while preserving original sampler arrays
    /// and the already-qualified ordinal interpretation.
    pub fn with_replaced_descriptors(&self, descriptors: Vec<Descriptor>) -> Result<Self, Error> {
        if !self.0.arrays.is_empty()
            || self
                .0
                .ordered
                .as_ref()
                .is_some_and(|ordered| !ordered.groups.is_empty())
            || descriptors.len() != self.0.descriptors.len()
            || descriptors
                .iter()
                .zip(self.0.descriptors.iter())
                .any(|(a, b)| {
                    a.binding != b.binding || a.element != b.element || a.write != b.write
                })
        {
            return Err(Error::Invalid("incompatible descriptor replacement"));
        }
        Ok(Self::build(
            descriptors,
            self.0.sparse.clone(),
            self.0.ordinals.clone(),
            Vec::new(),
            self.0.samplers.to_vec(),
            Vec::new(),
            None,
        ))
    }

    pub(super) fn build(
        descriptors: Vec<Descriptor>,
        sparse: BTreeSet<u32>,
        ordinals: Option<Box<[usize]>>,
        groups: Vec<SampledGroup>,
        samplers: Vec<SamplerGroup>,
        arrays: Vec<SampledBinding>,
        selected_from: Option<&Material>,
    ) -> Self {
        let heap_arrays =
            selected_from.map_or_else(|| heap::collect(&groups), |m| m.heap_arrays.clone());
        let mut textures = effects::Builder::default();
        let mut surfaces: smallvec::SmallVec<[(u64, Surface, bool, bool); 8]> =
            smallvec::SmallVec::new();
        let mut surface_indices: Option<FastHashMap<u64, usize>> = None;
        let mut buffers = Vec::new();
        let mut slots = Vec::new();
        let mut counts = BTreeMap::new();
        let mut deferred = 0;
        let mut binding_ids: smallvec::SmallVec<[u32; 16]> = sparse.iter().copied().collect();
        for (i, d) in descriptors.iter().enumerate() {
            binding_ids.push(d.binding);
            let ordinal = ordinals.as_ref().map_or(i, |all| all[i]);
            if matches!(
                d.value,
                DescriptorValue::OrderedSampled(_) | DescriptorValue::DeferredSampled(_)
            ) {
                slots.push(ordinal);
                *counts.entry(d.binding).or_default() += 1;
                deferred += usize::from(matches!(d.value, DescriptorValue::DeferredSampled(_)));
            }
            match &d.value {
                DescriptorValue::Texture(view)
                | DescriptorValue::OrderedSampled(view)
                | DescriptorValue::Combined(view, _) => {
                    let required = !matches!(d.value, DescriptorValue::OrderedSampled(_));
                    if required || d.write {
                        textures.view(view, d.write);
                    }
                    let id = view.surface().identity();
                    let pos = match &surface_indices {
                        Some(map) => map.get(&id).copied(),
                        None => surfaces.iter().position(|(sid, _, _, _)| *sid == id),
                    };
                    if let Some(idx) = pos {
                        surfaces[idx].2 |= d.write;
                        surfaces[idx].3 |= required;
                    } else {
                        let idx = surfaces.len();
                        surfaces.push((id, view.surface().clone(), d.write, required));
                        if let Some(map) = &mut surface_indices {
                            map.insert(id, idx);
                        } else if surfaces.len() == 16 {
                            let mut map =
                                FastHashMap::with_capacity_and_hasher(32, Default::default());
                            for (i, (sid, _, _, _)) in surfaces.iter().enumerate() {
                                map.insert(*sid, i);
                            }
                            surface_indices = Some(map);
                        }
                    }
                }
                DescriptorValue::Buffer(range) if selected_from.is_none() => {
                    buffers.push(PhysicalUse {
                        range: range.clone(),
                        write: d.write,
                        read_role: crate::PhysicalReadRole::DescriptorBuffer(d.binding),
                    })
                }
                _ => {}
            }
        }
        let shared = groups.iter().map(SampledGroup::count).sum::<usize>();
        for group in &groups {
            binding_ids.push(group.binding());
            *counts.entry(group.binding()).or_default() += group.count();
            deferred += group.deferred();
        }
        binding_ids.extend(samplers.iter().map(SamplerGroup::binding));
        binding_ids.extend(arrays.iter().map(SampledBinding::binding));
        if binding_ids.len() > 1 {
            binding_ids.sort_unstable();
            binding_ids.dedup();
        }
        let logical_count = descriptors.len()
            + shared
            + samplers.iter().map(SamplerGroup::count).sum::<usize>()
            + arrays.iter().map(SampledBinding::count).sum::<usize>();
        let ordered = (!slots.is_empty() || shared != 0).then(|| {
            let mut optional = slots.iter().copied().peekable();
            let mandatory = (0..descriptors.len())
                .map(|i| ordinals.as_ref().map_or(i, |all| all[i]))
                .filter(|i| optional.next_if_eq(i).is_none())
                .collect();
            Box::new(Ordered {
                mandatory,
                logical_count,
                count: slots.len() + shared,
                slots,
                counts,
                groups: groups.into_boxed_slice(),
                deferred,
                mandatory_surfaces: surfaces
                    .iter()
                    .filter_map(|(_, surface, write, required)| {
                        (*write || *required).then(|| surface.clone())
                    })
                    .collect(),
                resolved: Mutex::default(),
            })
        });
        surfaces.sort_unstable_by_key(|(_, _, w, _)| *w);
        let first_writer = surfaces.partition_point(|(_, _, w, _)| !w);
        let textures = textures.finish();
        Self(Arc::new(Material {
            descriptors: descriptors.into_boxed_slice(),
            binding_ids: binding_ids.into_iter().collect(),
            logical_count,
            products: Default::default(),
            measurement: Default::default(),
            launch_key: Default::default(),
            samplers: samplers.into_iter().collect(),
            arrays: arrays.into_iter().collect(),
            heap_arrays,
            textures,
            surfaces: surfaces
                .into_iter()
                .map(|(_, surface, _, _)| surface)
                .collect(),
            first_writer,
            // Ordered selection changes sampled descriptors only. Keep the
            // original mandatory buffer rows and their admitted group plans.
            buffers: selected_from.map_or_else(|| buffers.into(), |m| m.buffers.clone()),
            sparse,
            ordinals,
            ordered,
        }))
    }
}
