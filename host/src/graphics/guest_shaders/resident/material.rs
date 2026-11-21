//! One material owns its typed native descriptors and immutable lookup directory.
use super::super::descriptors::{Descriptors, Directories};
use super::*;
use std::sync::OnceLock;
mod charge;
mod executable;
mod footprint;
mod shared_sampled;

pub(in crate::graphics::guest_shaders) struct Material {
    pub(in crate::graphics::guest_shaders) descriptors: Descriptors<CheckedView>,
    qualify: Option<Arc<qualification::Plan>>,
    native: [OnceLock<Native>; 2],
    directory: [OnceLock<Lookup>; 2],
    executables: executable::Executables,
    metadata_revision: std::sync::atomic::AtomicUsize,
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
            executables: Default::default(),
            metadata_revision: Default::default(),
        }
    }

    pub(super) fn lookup(
        &self,
        runtime: bool,
        directories: &mut Directories,
        device: &mut Device,
        uses: &mut Vec<PhysicalUse>,
        checks: &mut Vec<nvn::NullCheck>,
    ) -> Result<(u64, u32), BootFault> {
        let cell = &self.directory[usize::from(runtime)];
        if cell.get().is_none() {
            let (headers, map) = self.descriptors.directory_map(runtime)?;
            let mut guards = Vec::new();
            let mut first = headers;
            for group in &self.descriptors.images {
                if group.null {
                    for (i, (view, _)) in group.elements.values().enumerate() {
                        if let CheckedView::NullSlot(at) = view {
                            guards.push((*at, ((first + i) * 16 + 8) as u64));
                        }
                    }
                }
                first += group.elements.len();
            }
            let lookup = if guards.is_empty() {
                let resident = directories.upload(map, device)?;
                Lookup {
                    resident,
                    template: Vec::new(),
                    guards,
                }
            } else {
                Lookup {
                    resident: None,
                    template: map.bytes(),
                    guards,
                }
            };
            if cell.set(lookup).is_ok() {
                self.metadata_changed();
            }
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
        let mut groups = Vec::new();
        let mut first = 0;
        for (index, group) in self.descriptors.images.iter().enumerate() {
            let spec = &group.declaration;
            let defer = defer && spec.runtime_array(true);
            let deferred = if defer {
                self.qualify.as_ref().and_then(|q| q.deferred(index))
            } else {
                None
            };
            if deferred.is_some()
                && let Some(shared) = shared_sampled::lend(
                    group,
                    first,
                    self.qualify.as_ref().unwrap().fixed_keys(index),
                    &mut descriptors,
                    &mut cache.native_rows,
                    device,
                )?
            {
                groups.push(shared);
                first += group.elements.len();
                continue;
            }
            for (element, (&key, (view, access))) in group.elements.iter().enumerate() {
                let write = access & n::ACCESS_WRITE != 0;
                descriptors.push((
                    first + element,
                    Descriptor {
                        write,
                        binding: spec.binding,
                        element: element as u32,
                        value: match view {
                            CheckedView::Image(image) => {
                                if !write && deferred.as_ref().is_some_and(|eligible| eligible(key))
                                {
                                    if image.prepare_ordered_detached(device)? {
                                        DescriptorValue::DeferredSampled(image.clone())
                                    } else {
                                        DescriptorValue::OrderedSampled(
                                            image.realize_prepared(device)?,
                                        )
                                    }
                                } else {
                                    DescriptorValue::Texture(image.realize_prepared(device)?)
                                }
                            }
                            CheckedView::NullSlot(_) => DescriptorValue::NullSampledImage,
                        },
                    },
                ));
            }
            first += group.elements.len();
            cache.native_rows.expanded += group.elements.len() as u64;
        }
        if let Some((binding, rows)) = &self.descriptors.samplers {
            if rows.native.get().is_none() {
                let samplers = rows
                    .entries
                    .values()
                    .map(|&params| {
                        cached(&mut cache.samplers, params, || {
                            let info = sampler::native(&params, device.caps())?;
                            device.sampler(&info).map_err(fault)
                        })
                    })
                    .collect::<Result<Arc<[Sampler]>, _>>()?;
                let _ = rows.native.set(samplers);
            }
            for (element, sampler) in rows.native.get().unwrap().iter().enumerate() {
                descriptors.push((
                    first + element,
                    Descriptor {
                        write: false,
                        binding: *binding,
                        element: element as u32,
                        value: DescriptorValue::Sampler(sampler.clone()),
                    },
                ));
            }
            cache.native_rows.expanded += rows.entries.len() as u64;
        }
        let installed = if descriptors.is_empty() && groups.is_empty() {
            Native {
                materials: Arc::default(),
                selector: None,
            }
        } else {
            let material = if groups.is_empty() {
                DescriptorMaterial::new(descriptors.into_iter().map(|(_, row)| row).collect())
            } else {
                DescriptorMaterial::with_sampled_groups(descriptors, groups).map_err(fault)?
            };
            let selector = self
                .qualify
                .as_ref()
                .and_then(|plan| plan.realize(&self.descriptors, &material));
            Native {
                materials: Arc::new([material]),
                selector,
            }
        };
        let installed = native.get_or_init(|| installed);
        self.metadata_changed();
        Ok(installed)
    }
}
