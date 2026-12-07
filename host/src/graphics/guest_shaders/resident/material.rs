//! One material owns its typed native descriptors and immutable lookup directory.
use super::super::descriptors::{Descriptors, QueryRow};
use super::*;
use std::sync::{Mutex, OnceLock, atomic::Ordering};
mod complete_sampled {
    //! One complete read-only catalogue lends original ready pages and a device table.
    //! This path retains full read effects. It never substitutes for sparse selection.
    use super::*;
    use crate::graphics::guest_shaders::descriptors::Group;

    pub(super) fn lend(
        group: &Group<CheckedView>,
        first: usize,
        stats: &NativeRows,
        device: &mut Device,
    ) -> Result<Option<nvn::SampledBinding>, BootFault> {
        let Some(catalogue) = group.elements.catalogue() else {
            return Ok(None);
        };
        let _build = catalogue
            .complete
            .get()
            .is_none()
            .then(|| catalogue.native_build.lock().map_err(fault))
            .transpose()?;
        if catalogue.complete.get().is_none() {
            let mut pages = Vec::with_capacity(catalogue.entries.pages.len());
            for page in &catalogue.entries.pages {
                let _page = page
                    .complete
                    .get()
                    .is_none()
                    .then(|| page.native_build.lock().map_err(fault))
                    .transpose()?;
                if page.complete.get().is_none() {
                    let mut views = Vec::with_capacity(page.entries.len());
                    for (_, (checked, access)) in &page.entries {
                        let CheckedView::Image(image) = checked else {
                            return Err(fault("null slot in complete sampled page"));
                        };
                        if *access != n::ACCESS_READ {
                            return Err(fault("writable row in complete sampled page"));
                        }
                        views.push(image.realize_prepared(device)?);
                    }
                    stats.complete_page(views.len());
                    let native = Arc::new(nvn::SampledPage::new(views).map_err(fault)?);
                    let _ = page.complete.set(native);
                }
                pages.push(page.complete.get().unwrap().clone());
            }
            let array = Arc::new(nvn::SampledArray::new(pages).map_err(fault)?);
            stats.complete_build(array.len());
            let _ = catalogue.complete.set(array);
        }
        let array = catalogue.complete.get().unwrap();
        stats.complete_lend(array.len());
        Ok(Some(
            nvn::SampledBinding::new(group.declaration.binding, first, array.clone())
                .map_err(fault)?,
        ))
    }
}
mod executable;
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
    pub material: Option<DescriptorMaterial>,
    pub selector: Option<Arc<qualification::Selector>>,
}

struct Lookup {
    resident: Option<PhysicalSlice>,
    rows: Vec<PhysicalSlice>,
    /// Pre-built immutable physical uses for guard-free lookups so `CachedPacket`
    /// never clones `Material::lookup` slices into long-lived `TemplateCache` entries.
    cached_uses: Option<nvn::PhysicalInputs>,
    template: Vec<u8>,
    guards: Vec<(u64, u64)>,
    segmented_null: bool,
    query: QueryLookup,
}

enum QueryLookup {
    Empty,
    Resident(PhysicalSlice),
    Guarded {
        bytes: Vec<u8>,
        guards: Vec<(u64, u64)>,
    },
}

impl QueryLookup {
    fn prepare(rows: &[QueryRow], device: &Device) -> Result<Self, BootFault> {
        if rows.is_empty() {
            return Ok(Self::Empty);
        }
        let bytes = roots::words(rows.iter().flat_map(|row| row.words));
        let guards = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| row.null_slot.map(|at| (at, i as u64 * 16)))
            .collect::<Vec<_>>();
        if guards.is_empty() {
            let slice = device.retained_constant(&bytes).map_err(fault)?;
            Ok(Self::Resident(slice))
        } else {
            Ok(Self::Guarded { bytes, guards })
        }
    }

    fn resident(&self) -> Option<&PhysicalSlice> {
        if let Self::Resident(slice) = self {
            Some(slice)
        } else {
            None
        }
    }

    fn bind(
        &self,
        device: &Device,
        uses: &mut smallvec::SmallVec<[PhysicalUse; 8]>,
    ) -> Result<u64, BootFault> {
        let slice = match self {
            Self::Empty => return Ok(0),
            Self::Resident(slice) => slice.clone(),
            Self::Guarded { bytes, .. } => device.retained_private_data(bytes).map_err(fault)?,
        };
        let address = slice.address();
        uses.push(PhysicalUse {
            range: slice,
            write: false,
            read_role: nvn::PhysicalReadRole::Private,
        });
        Ok(address)
    }
}

impl Material {
    /// Borrow pre-built immutable lookup physical uses when this material has a
    /// guard-free resident directory, avoiding `TemplateCache` pinning of arena pages.
    pub(super) fn cached_lookup_inputs(&self, runtime: bool) -> Option<&nvn::PhysicalInputs> {
        self.directory[usize::from(runtime)]
            .get()?
            .cached_uses
            .as_ref()
    }

    /// Borrow the cached native `DescriptorMaterial` without letting dead
    /// `CachedPacket` entries retain strong `ResidentHeap` array references.
    pub(super) fn cached_native_material(&self, defer: bool) -> Option<&DescriptorMaterial> {
        self.native[usize::from(defer)].get()?.material.as_ref()
    }

    /// Materialize a previously initialized guarded (`NullSlot` / guarded-query)
    /// lookup without taking `directory_build` or `directories` locks, so
    /// `CachedPacket` can hit for guarded materials without pinning ReBAR pages.
    pub(super) fn bind_cached_guarded_lookup(
        &self,
        runtime: bool,
        device: &Device,
        uses: &mut smallvec::SmallVec<[PhysicalUse; 8]>,
    ) -> Option<Result<((u64, u32), u64), BootFault>> {
        let lookup = self.directory[usize::from(runtime)].get()?;
        Some(Self::bind_lookup_entry(lookup, device, uses))
    }

    fn bind_lookup_entry(
        lookup: &Lookup,
        device: &Device,
        uses: &mut smallvec::SmallVec<[PhysicalUse; 8]>,
    ) -> Result<((u64, u32), u64), BootFault> {
        let query = lookup.query.bind(device, uses)?;
        let slice = if let Some(slice) = &lookup.resident {
            slice.clone()
        } else if lookup.guards.is_empty() {
            return Ok(((0, 0), query));
        } else if lookup.segmented_null {
            // Each NullSlot group gets a 1-entry direct table (`base=0, len=1`)
            // filled with the absent sentinel. A null descriptor covers that miss.
            let null_len = lookup.guards.len() * 4;
            let null_stack = [0xffu8; 64];
            let null_heap;
            let null_bytes: &[u8] = if null_len <= null_stack.len() {
                &null_stack[..null_len]
            } else {
                null_heap = vec![0xffu8; null_len];
                &null_heap
            };
            let null_table = device.retained_private_data(null_bytes).map_err(fault)?;
            let mut header: smallvec::SmallVec<[u8; 256]> =
                smallvec::SmallVec::from_slice(&lookup.template);
            for (idx, &(_, group_index)) in lookup.guards.iter().enumerate() {
                let elem_offset = (idx * 4) as u64;
                let elem_slice = null_table.slice(elem_offset, 4).map_err(fault)?;
                let words = n::ImageMapSlice {
                    base_handle: 0,
                    table_len: 1,
                    address: elem_slice.address(),
                }
                .words();
                let dst = (group_index as usize + 1) * 16;
                for (w, word) in words.into_iter().enumerate() {
                    header[dst + w * 4..dst + (w + 1) * 4].copy_from_slice(&word.to_le_bytes());
                }
            }
            uses.push(PhysicalUse {
                range: null_table,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            });
            device.retained_constant(&header).map_err(fault)?
        } else {
            // The checked slot and writable ordinals belong to this packet's mapping.
            let slice = device
                .retained_private_data(&lookup.template)
                .map_err(fault)?;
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
        Ok((entry, query))
    }

    /// Borrow a guard-free directory and query table with their physical uses.
    pub(super) fn cached_lookup_entry(
        &self,
        runtime: bool,
    ) -> Option<((u64, u32), u64, &nvn::PhysicalInputs)> {
        let lookup = self.directory[usize::from(runtime)].get()?;
        let uses = lookup.cached_uses.as_ref()?;
        let entry = match &lookup.resident {
            Some(slice) => (slice.address(), (slice.size() / 16) as u32),
            None => (0, 0),
        };
        let query = lookup.query.resident().map_or(0, PhysicalSlice::address);
        Some((entry, query, uses))
    }

    pub(super) fn image_slots(&self) -> Box<[scene::ImageSlot]> {
        let total: usize = self
            .descriptors
            .images
            .iter()
            .map(|group| group.elements.len())
            .sum();
        let mut slots = Vec::with_capacity(total);
        for group in &self.descriptors.images {
            let binding = group.declaration.binding;
            let storage = group.declaration.kind == n::ImageKind::Storage;
            for (element, (&tic, _)) in group.elements.iter().enumerate() {
                slots.push(scene::ImageSlot {
                    binding,
                    element: element as u32,
                    tic,
                    storage,
                });
            }
        }
        slots.into_boxed_slice()
    }

    /// Refresh after lazy realization, not on every unchanged recipe hit.
    pub(in crate::graphics::guest_shaders) fn metadata_revision(&self) -> usize {
        self.metadata_revision.load(Ordering::Acquire)
    }
    fn metadata_changed(&self) {
        self.metadata_revision.fetch_add(1, Ordering::Release);
    }
    pub(in crate::graphics::guest_shaders) fn private_bytes(&self) -> usize {
        let mut bytes = size_of::<Self>()
            + 2 * size_of::<usize>()
            + self.descriptors.private_bytes()
            + self.executables.capacity_bytes()
            + self.qualify.as_ref().map_or(0, |p| p.private_bytes());
        for native in self.native.iter().filter_map(OnceLock::get) {
            bytes += native
                .material
                .as_ref()
                .map_or(0, DescriptorMaterial::private_metadata_bytes)
                + native
                    .selector
                    .as_ref()
                    .map_or(0, |s| s.private_bytes(&self.descriptors));
        }
        for lookup in self.directory.iter().filter_map(OnceLock::get) {
            bytes += lookup.template.capacity()
                + lookup.guards.capacity() * size_of::<(u64, u64)>()
                + lookup.rows.capacity() * size_of::<PhysicalSlice>();
            if let QueryLookup::Guarded {
                bytes: data,
                guards,
            } = &lookup.query
            {
                bytes += data.capacity() + guards.capacity() * size_of::<(u64, u64)>();
            }
        }
        bytes
    }
    pub(in crate::graphics::guest_shaders) fn storage(&self) -> Vec<nvn::AllocationWitness> {
        let mut storage = Vec::<nvn::AllocationWitness>::new();
        for slice in self
            .directory
            .iter()
            .filter_map(OnceLock::get)
            .flat_map(|v| {
                v.resident
                    .iter()
                    .chain(v.rows.iter())
                    .chain(v.query.resident())
            })
        {
            let owner = slice.allocation_witness();
            if !storage
                .iter()
                .any(|prior| prior.identity() == owner.identity())
            {
                storage.push(owner);
            }
        }
        storage
    }

    pub(in crate::graphics::guest_shaders) fn new(
        source: &n::Source,
        descriptors: Descriptors<CheckedView>,
        analysis: &n::Analysis,
        words: &[Option<u32>],
    ) -> Self {
        Self::new_prepared(
            descriptors,
            &qualification::Program::new(source, analysis),
            words,
        )
    }

    pub(in crate::graphics::guest_shaders) fn new_prepared(
        descriptors: Descriptors<CheckedView>,
        program: &qualification::Program,
        words: &[Option<u32>],
    ) -> Self {
        let qualify = program.bind(&descriptors, words).map(Arc::new);
        Self::from_prepared_plan(descriptors, qualify)
    }

    pub(in crate::graphics::guest_shaders) fn from_prepared_plan(
        descriptors: Descriptors<CheckedView>,
        qualify: Option<Arc<qualification::Plan>>,
    ) -> Self {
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

    pub(in crate::graphics::guest_shaders) fn qualification_plan(
        &self,
    ) -> Option<Arc<qualification::Plan>> {
        self.qualify.clone()
    }

    pub(in crate::graphics::guest_shaders) async fn admit_inputs_ordered(
        &self,
        device: &Device,
    ) -> Result<(), BootFault> {
        if self.inputs.get().is_none() {
            let mut rows = 0;
            let mut bytes = 0u64;
            for input in self.input_steps(device.caps().partial_descriptors) {
                if let Some(size) = input.admit(device)? {
                    rows += 1;
                    bytes = bytes.saturating_add(size);
                    if rows >= 64 || bytes >= 32 << 20 {
                        // No address-space, image, descriptor or actor-cache
                        // loan survives this checkpoint; keep the exact row.
                        crate::graphics::guest_commands::yield_realizer().await;
                        rows = 0;
                        bytes = 0;
                    }
                }
            }
            let _ = self.inputs.set(());
        }
        Ok(())
    }

    pub(in crate::graphics::guest_shaders) fn admit_inputs_blocking(
        &self,
        device: &Device,
    ) -> Result<(), BootFault> {
        if self.inputs.get().is_none() {
            for input in self.input_steps(device.caps().partial_descriptors) {
                input.admit(device)?;
            }
            let _ = self.inputs.set(());
        }
        Ok(())
    }

    fn input_steps<'a>(&'a self, sparse: bool) -> impl Iterator<Item = Input<'a>> {
        self.descriptors
            .images
            .iter()
            .enumerate()
            .flat_map(move |(index, group)| {
                let optional = self
                    .qualify
                    .as_ref()
                    .filter(|_| sparse && group.declaration.runtime_array(true))
                    .and_then(|plan| plan.deferred(index));
                let image = move |(&id, (view, access)): (&u32, &'a (CheckedView, u32))| {
                    let CheckedView::Image(image) = view else {
                        return None;
                    };
                    Some(Input::Image {
                        image,
                        optional: access & n::ACCESS_WRITE == 0
                            && optional.as_ref().is_some_and(|predicate| predicate(id)),
                    })
                };
                let steps: Box<dyn Iterator<Item = Input<'_>>> = match group.elements.catalogue() {
                    Some(rows) if rows.admitted_inputs.get().is_some() => {
                        Box::new(std::iter::empty())
                    }
                    Some(rows) => Box::new(
                        rows.entries
                            .pages
                            .iter()
                            .filter(|page| page.admitted_inputs.get().is_none())
                            .flat_map(move |page| {
                                page.entries
                                    .iter()
                                    .filter_map(move |(key, entry)| image((key, entry)))
                                    .chain(std::iter::once(Input::Page(&page.admitted_inputs)))
                            })
                            .chain(std::iter::once(Input::Page(&rows.admitted_inputs))),
                    ),
                    None => Box::new(group.elements.iter().filter_map(image)),
                };
                steps
            })
    }

    pub(super) fn lookup(
        &self,
        runtime: bool,
        directories: &cache::DirectoriesLock,
        device: &mut Device,
        uses: &mut smallvec::SmallVec<[PhysicalUse; 8]>,
    ) -> Result<((u64, u32), u64), BootFault> {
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
            let mut null_groups = Vec::new();
            let mut first = headers;
            let mut segmented = runtime;
            for (group_index, group) in self.descriptors.images.iter().enumerate() {
                if group.null {
                    let mut single_slot_zero = group.elements.len() == 1;
                    for (i, (&handle, (view, _))) in group.elements.iter().enumerate() {
                        if let CheckedView::NullSlot(at) = view {
                            guards.push((*at, ((first + i) * 16 + 8) as u64));
                            if handle != 0 {
                                single_slot_zero = false;
                            }
                        } else {
                            single_slot_zero = false;
                        }
                    }
                    if runtime && single_slot_zero && group.elements.len() == 1 {
                        null_groups.push(group_index);
                    } else {
                        segmented = false;
                    }
                }
                first += group.elements.len();
            }
            let query = QueryLookup::prepare(&self.descriptors.queries, device)?;
            let lookup = if guards.is_empty() {
                let (resident, rows) = if segmented {
                    let read_hit = directories
                        .read()
                        .map_err(fault)?
                        .try_upload_segmented(&map, device);
                    match read_hit {
                        Some(Some((header, rows))) => (Some(header), rows),
                        Some(None) => {
                            return Err(fault((
                                "runtime segmented directory upload unsupported",
                                "try_none",
                                self.descriptors.images.len(),
                            )));
                        }
                        None => {
                            let mut directories = directories.write().map_err(fault)?;
                            if let Some((header, rows)) =
                                directories.upload_segmented(&map, device)?
                            {
                                (Some(header), rows)
                            } else {
                                return Err(fault((
                                    "runtime segmented directory upload unsupported",
                                    "upload_none",
                                    self.descriptors.images.len(),
                                )));
                            }
                        }
                    }
                } else {
                    let mut directories = directories.write().map_err(fault)?;
                    (directories.upload(map, device)?, Vec::new())
                };
                let cached_uses = if matches!(query, QueryLookup::Guarded { .. }) {
                    None
                } else {
                    let query_row = query.resident();
                    let mut uses = Vec::with_capacity(
                        rows.len()
                            + usize::from(resident.is_some())
                            + usize::from(query_row.is_some()),
                    );
                    uses.extend(
                        rows.iter()
                            .chain(resident.iter())
                            .chain(query_row)
                            .cloned()
                            .map(|range| PhysicalUse {
                                range,
                                write: false,
                                read_role: nvn::PhysicalReadRole::Private,
                            }),
                    );
                    Some(match uses.len() {
                        0 => nvn::PhysicalInputs::default(),
                        1 => nvn::PhysicalInputs::single(uses.pop().unwrap()),
                        _ => uses.into(),
                    })
                };
                Lookup {
                    resident,
                    rows,
                    cached_uses,
                    template: Vec::new(),
                    guards,
                    segmented_null: false,
                    query,
                }
            } else if segmented && null_groups.len() == guards.len() {
                let mut directories = directories.write().map_err(fault)?;
                if let Some((template, rows)) =
                    directories.upload_segmented_header_template(&map, &null_groups, device)?
                {
                    let seg_guards = guards
                        .iter()
                        .zip(&null_groups)
                        .map(|(&(at, _), &group_index)| (at, group_index as u64))
                        .collect();
                    Lookup {
                        resident: None,
                        rows,
                        cached_uses: None,
                        template,
                        guards: seg_guards,
                        segmented_null: true,
                        query,
                    }
                } else {
                    eprintln!(
                        "nvn.dir_flat_fallback runtime={runtime} guards={} reason=null_template_none groups={}",
                        guards.len(),
                        self.descriptors.images.len()
                    );
                    Lookup {
                        resident: None,
                        rows: Vec::new(),
                        cached_uses: None,
                        template: map.bytes(),
                        guards,
                        segmented_null: false,
                        query,
                    }
                }
            } else {
                if runtime {
                    eprintln!(
                        "nvn.dir_flat_fallback runtime={runtime} guards={} reason=non_slot0_null groups={}",
                        guards.len(),
                        self.descriptors.images.len()
                    );
                }
                Lookup {
                    resident: None,
                    rows: Vec::new(),
                    cached_uses: None,
                    template: map.bytes(),
                    guards,
                    segmented_null: false,
                    query,
                }
            };
            if cell.set(lookup).is_ok() {
                self.metadata_changed();
            }
        }
        drop(build);
        let lookup = cell.get().unwrap();
        Self::bind_lookup_entry(lookup, device, uses)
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
        self.descriptors.qualify_view_uses(device)?;
        let image_groups = self.descriptors.images.len();
        let mut descriptors = Vec::with_capacity(image_groups.saturating_mul(2).min(64));
        let mut groups = Vec::with_capacity(image_groups);
        let mut arrays = Vec::with_capacity(image_groups);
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
                                    if image.detached_admitted()? {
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
            let numeric = n::SamplerNumeric::for_images(
                self.descriptors.images.iter().map(|g| &g.declaration),
            );
            let native = &rows.native[numeric as usize];
            if native.get().is_none() {
                let values = rows
                    .entries
                    .iter()
                    .zip(rows.modes.iter())
                    .flat_map(|((&id, params), modes)| {
                        numeric
                            .variants()
                            .iter()
                            .map(move |&integer| (id, params, integer, *modes))
                    })
                    .map(|(id, params, integer, modes)| {
                        let sampler = params.native(integer)?;
                        let created = device
                            .sampler_with_options(&sampler.info, sampler.options)
                            .map_err(fault)?;
                        if id != u32::MAX && rows.pool_count > id {
                            let slot = rows.pool_base + id * 2 + u32::from(integer);
                            device.place_direct_sampler(slot, &created).map_err(fault)?;
                            let word = n::SamplerBinding::encode_policy(modes);
                            let bytes = word.to_le_bytes();
                            device
                                .direct_sideband(
                                    true,
                                    rows.pool_base,
                                    u64::from(rows.pool_count) * 4,
                                )
                                .map_err(fault)?;
                            device
                                .direct_sideband_write(
                                    true,
                                    rows.pool_base,
                                    u64::from(id) * 4,
                                    &bytes,
                                )
                                .map_err(fault)?;
                        }
                        Ok(created)
                    })
                    .collect::<Result<Arc<[Sampler]>, _>>()?;
                let array = nvn::SamplerArray::new(values).map_err(fault)?;
                let _ = native.set(array);
            }
            samplers.push(
                nvn::SamplerGroup::new(*binding, first, native.get().unwrap().clone())
                    .map_err(fault)?,
            );
        }
        let installed = if descriptors.is_empty()
            && groups.is_empty()
            && samplers.is_empty()
            && arrays.is_empty()
        {
            Native {
                material: None,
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
                material: Some(material),
                selector,
            }
        };
        let installed = native.get_or_init(|| installed);
        self.metadata_changed();
        Ok(installed)
    }
}

enum Input<'a> {
    Image {
        image: &'a crate::graphics::guest_memory::PreparedTextureView,
        optional: bool,
    },
    Page(&'a OnceLock<()>),
}

impl Input<'_> {
    fn admit(self, device: &Device) -> Result<Option<u64>, BootFault> {
        match self {
            Self::Image { image, optional } => image.admit_preparation(device, optional),
            Self::Page(receipt) => {
                let _ = receipt.set(());
                Ok(None)
            }
        }
    }
}
