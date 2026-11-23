//! One material owns its typed native descriptors and immutable lookup directory.
use super::super::descriptors::{Descriptors, Directories};
use super::*;
use std::sync::{Mutex, OnceLock};
mod charge;
mod complete_sampled;
mod executable;
mod footprint;
mod shared_sampled;

pub(in crate::graphics::guest_shaders) struct Material {
    pub(in crate::graphics::guest_shaders) descriptors: Descriptors<CheckedView>,
    qualify: Option<Arc<qualification::Plan>>,
    native: [OnceLock<Native>; 2],
    native_build: [Mutex<()>; 2],
    inputs: OnceLock<()>,
    directory: [OnceLock<Lookup>; 2],
    directory_build: [Mutex<()>; 2],
    executables: executable::Executables,
    metadata_revision: std::sync::atomic::AtomicUsize,
}

pub(super) struct Native {
    pub materials: Arc<[DescriptorMaterial]>,
    pub selector: Option<Arc<qualification::Selector>>,
}

struct Lookup {
    resident: Option<PhysicalSlice>,
    rows: Vec<PhysicalSlice>,
    template: Vec<u8>,
    guards: Vec<(u64, u64)>,
}

impl Material {
    pub(in crate::graphics::guest_shaders) fn new(
        descriptors: Descriptors<CheckedView>,
        analysis: &n::Analysis,
        words: &[Option<u32>],
    ) -> Self {
        Self::new_prepared(descriptors, &qualification::Program::new(analysis), words)
    }

    pub(in crate::graphics::guest_shaders) fn new_prepared(
        descriptors: Descriptors<CheckedView>,
        program: &qualification::Program,
        words: &[Option<u32>],
    ) -> Self {
        let qualify = program.bind(&descriptors, words).map(Arc::new);
        Self {
            descriptors,
            qualify,
            native: Default::default(),
            native_build: Default::default(),
            inputs: Default::default(),
            directory: Default::default(),
            directory_build: Default::default(),
            executables: Default::default(),
            metadata_revision: Default::default(),
        }
    }

    /// Preserve the ordered guest acquisition cut before native packet jobs.
    pub(in crate::graphics::guest_shaders) fn admit_inputs(
        &self,
        device: &Device,
    ) -> Result<(), BootFault> {
        if self.inputs.get().is_none() {
            for group in &self.descriptors.images {
                let catalogue = group.elements.catalogue();
                if catalogue.is_some_and(|rows| rows.admitted_inputs.get().is_some()) {
                    continue;
                }
                if let Some(rows) = catalogue {
                    for page in &rows.entries.pages {
                        if page.admitted_inputs.get().is_some() {
                            continue;
                        }
                        for (_, (view, _)) in &page.entries {
                            if let CheckedView::Image(image) = view {
                                image.admit_preparation(device)?;
                            }
                        }
                        let _ = page.admitted_inputs.set(());
                    }
                } else {
                    for (view, _) in group.elements.values() {
                        if let CheckedView::Image(image) = view {
                            image.admit_preparation(device)?;
                        }
                    }
                }
                if let Some(rows) = catalogue {
                    let _ = rows.admitted_inputs.set(());
                }
            }
            let _ = self.inputs.set(());
        }
        Ok(())
    }

    pub(super) fn lookup(
        &self,
        runtime: bool,
        directories: &Mutex<Directories>,
        device: &mut Device,
        uses: &mut Vec<PhysicalUse>,
        checks: &mut Vec<nvn::NullCheck>,
    ) -> Result<(u64, u32), BootFault> {
        let cell = &self.directory[usize::from(runtime)];
        let build = cell
            .get()
            .is_none()
            .then(|| {
                self.directory_build[usize::from(runtime)]
                    .lock()
                    .map_err(fault)
            })
            .transpose()?;
        if cell.get().is_none() {
            let (headers, map) = self.descriptors.directory_map(runtime)?;
            let mut guards = Vec::new();
            let mut first = headers;
            let mut segmented = runtime;
            for group in &self.descriptors.images {
                if group.null {
                    segmented = false;
                    for (i, (view, _)) in group.elements.values().enumerate() {
                        if let CheckedView::NullSlot(at) = view {
                            guards.push((*at, ((first + i) * 16 + 8) as u64));
                        }
                    }
                }
                first += group.elements.len();
            }
            let lookup = if guards.is_empty() {
                let mut directories = directories.lock().map_err(fault)?;
                let split = if segmented {
                    directories.upload_segmented(&map, device)?
                } else {
                    None
                };
                let (resident, rows) = if let Some((header, rows)) = split {
                    (Some(header), rows)
                } else {
                    (directories.upload(map, device)?, Vec::new())
                };
                Lookup {
                    resident,
                    rows,
                    template: Vec::new(),
                    guards,
                }
            } else {
                Lookup {
                    resident: None,
                    rows: Vec::new(),
                    template: map.bytes(),
                    guards,
                }
            };
            if cell.set(lookup).is_ok() {
                self.metadata_changed();
            }
        }
        drop(build);
        let lookup = cell.get().unwrap();
        let slice = if let Some(slice) = &lookup.resident {
            slice.clone()
        } else if lookup.guards.is_empty() {
            return Ok((0, 0));
        } else {
            // The checked slot and writable ordinals belong to this packet's mapping.
            let slice = device
                .retained_private_data(&lookup.template)
                .map_err(fault)?;
            for &(at, offset) in &lookup.guards {
                checks.push(
                    device
                        .null_check(at, slice.slice(offset, 4).map_err(fault)?)
                        .map_err(fault)?,
                );
            }
            slice
        };
        // Row buffers are ordinary immutable physical reads with their original
        // upload receipts. The header contains addresses, never ownership.
        uses.extend(lookup.rows.iter().cloned().map(|range| PhysicalUse {
            range,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        }));
        let entry = (slice.address(), (slice.size() / 16) as u32);
        uses.push(PhysicalUse {
            range: slice,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        });
        Ok(entry)
    }

    pub(super) fn native(
        &self,
        cache: &NativeCache,
        device: &mut Device,
        defer: bool,
    ) -> Result<&Native, BootFault> {
        let native = &self.native[usize::from(defer)];
        if let Some(entries) = native.get() {
            return Ok(entries);
        }
        let _build = self.native_build[usize::from(defer)]
            .lock()
            .map_err(fault)?;
        if let Some(entries) = native.get() {
            return Ok(entries);
        }
        let mut descriptors = Vec::new();
        let mut groups = Vec::new();
        let mut arrays = Vec::new();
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
                    &cache.native_rows,
                    device,
                )?
            {
                groups.push(shared);
                first += group.elements.len();
                continue;
            }
            if defer
                && deferred.is_none()
                && let Some(array) =
                    complete_sampled::lend(group, first, &cache.native_rows, device)?
            {
                arrays.push(array);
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
            cache.native_rows.expanded(group.elements.len());
        }
        let mut samplers = Vec::new();
        if let Some((binding, rows)) = &self.descriptors.samplers
            && !rows.entries.is_empty()
        {
            if rows.native.get().is_none() {
                let values = rows
                    .entries
                    .values()
                    .map(|params| device.sampler(&sampler::native(params)?).map_err(fault))
                    .collect::<Result<Arc<[Sampler]>, _>>()?;
                let array = nvn::SamplerArray::new(values).map_err(fault)?;
                let _ = rows.native.set(array);
            }
            samplers.push(
                nvn::SamplerGroup::new(*binding, first, rows.native.get().unwrap().clone())
                    .map_err(fault)?,
            );
        }
        let installed = if descriptors.is_empty()
            && groups.is_empty()
            && samplers.is_empty()
            && arrays.is_empty()
        {
            Native {
                materials: Arc::default(),
                selector: None,
            }
        } else {
            let material =
                DescriptorMaterial::with_complete_arrays(descriptors, groups, samplers, arrays)
                    .map_err(fault)?;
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
