//! One material owns its typed native descriptors and immutable lookup directory.
use super::super::descriptors::Descriptors;
use super::*;
use std::sync::OnceLock;

pub(in crate::graphics::guest_shaders) struct Material {
    pub(in crate::graphics::guest_shaders) descriptors: Descriptors<CheckedView>,
    qualify: Option<Arc<qualification::Plan>>,
    native: [OnceLock<Native>; 2],
    directory: [OnceLock<Lookup>; 2],
}

pub(super) struct Native {
    pub materials: Arc<[DescriptorMaterial]>,
    pub selector: Option<Arc<qualification::Selector>>,
}

struct Lookup {
    resident: Option<PhysicalSlice>,
    template: Vec<u8>,
    guards: Vec<(u64, u64)>,
}

impl Material {
    pub(in crate::graphics::guest_shaders) fn new(
        descriptors: Descriptors<CheckedView>,
        analysis: &n::Analysis,
        words: &[Option<u32>],
    ) -> Self {
        let qualify = qualification::Plan::compile(&descriptors, analysis, words).map(Arc::new);
        Self {
            descriptors,
            qualify,
            native: Default::default(),
            directory: Default::default(),
        }
    }

    pub(super) fn lookup(
        &self,
        runtime: bool,
        device: &mut Device,
        uses: &mut Vec<PhysicalUse>,
        checks: &mut Vec<nvn::NullCheck>,
    ) -> Result<(u64, u32), BootFault> {
        let cell = &self.directory[usize::from(runtime)];
        if cell.get().is_none() {
            let (headers, bytes) = self.descriptors.directory_words(runtime)?;
            let guards: Vec<_> = self
                .descriptors
                .images
                .iter()
                .flat_map(|g| g.elements.values())
                .enumerate()
                .filter_map(|(i, (v, _))| match v {
                    CheckedView::NullSlot(at) => Some((*at, ((headers + i) * 16 + 8) as u64)),
                    _ => None,
                })
                .collect();
            let lookup = if guards.is_empty() {
                let resident = (!bytes.is_empty())
                    .then(|| device.constant(&bytes))
                    .transpose()
                    .map_err(fault)?;
                Lookup {
                    resident,
                    template: Vec::new(),
                    guards,
                }
            } else {
                Lookup {
                    resident: None,
                    template: bytes,
                    guards,
                }
            };
            let _ = cell.set(lookup);
        }
        let lookup = cell.get().unwrap();
        let slice = if let Some(slice) = &lookup.resident {
            slice.clone()
        } else if lookup.guards.is_empty() {
            return Ok((0, 0));
        } else {
            // The checked slot and writable ordinals belong to this packet's mapping.
            let slice = device.private_data(&lookup.template).map_err(fault)?;
            for &(at, offset) in &lookup.guards {
                checks.push(
                    device
                        .null_check(at, slice.slice(offset, 4).map_err(fault)?)
                        .map_err(fault)?,
                );
            }
            slice
        };
        let entry = (slice.address(), (slice.size() / 16) as u32);
        uses.push(PhysicalUse {
            range: slice,
            write: false,
        });
        Ok(entry)
    }

    pub(super) fn native(
        &self,
        cache: &mut StableCache,
        device: &mut Device,
        defer: bool,
    ) -> Result<&Native, BootFault> {
        let native = &self.native[usize::from(defer)];
        if let Some(entries) = native.get() {
            return Ok(entries);
        }
        let mut descriptors = Vec::new();
        for (index, group) in self.descriptors.images.iter().enumerate() {
            let spec = &group.declaration;
            let defer = defer && spec.runtime_array(true);
            for (element, (&key, (view, access))) in group.elements.iter().enumerate() {
                let write = access & n::ACCESS_WRITE != 0;
                descriptors.push(Descriptor {
                    write,
                    binding: spec.binding,
                    element: element as u32,
                    value: match view {
                        CheckedView::Image(image) => {
                            if defer
                                && !write
                                && self
                                    .qualify
                                    .as_ref()
                                    .is_some_and(|q| q.may_skip(index, key))
                            {
                                if image.prepare_ordered_sampled(device)? {
                                    DescriptorValue::DeferredSampled(image.clone())
                                } else {
                                    DescriptorValue::OrderedSampled(image.realize(device)?)
                                }
                            } else {
                                DescriptorValue::Texture(image.realize(device)?)
                            }
                        }
                        CheckedView::NullSlot(_) => DescriptorValue::NullSampledImage,
                    },
                });
            }
        }
        if let Some((decl, entries)) = &self.descriptors.samplers {
            for (element, &params) in entries.values().enumerate() {
                let sampler = cached(&mut cache.samplers, params, || {
                    let info = sampler::native(&params, device.caps())?;
                    device.sampler(&info).map_err(fault)
                })?;
                descriptors.push(Descriptor {
                    write: false,
                    binding: decl.binding,
                    element: element as u32,
                    value: DescriptorValue::Sampler(sampler),
                });
            }
        }
        Ok(native.get_or_init(|| {
            if descriptors.is_empty() {
                Native {
                    materials: Arc::default(),
                    selector: None,
                }
            } else {
                let material = DescriptorMaterial::new(descriptors);
                let selector = self
                    .qualify
                    .as_ref()
                    .and_then(|plan| plan.realize(&self.descriptors, &material));
                Native {
                    materials: Arc::new([material]),
                    selector,
                }
            }
        }))
    }
}
