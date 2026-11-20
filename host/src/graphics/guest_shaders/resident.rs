//! Materialize a changed recipe once. Root addresses name retained physical
//! slices; recorders consume only the resulting typed buffer/view owners.
use super::{
    banks::Bank,
    pools::CheckedView,
    roots::{self, ResolvedWindow},
    stages::Recipe,
    *,
};
use crate::graphics::guest_memory::DescriptorWitness;
use nvn::{
    BindingLayout, Descriptor, DescriptorMaterial, DescriptorValue, Device, PhysicalSlice,
    PhysicalUse, Pipeline, Sampler,
};
use std::collections::VecDeque;
mod fade;
mod mappings;
mod material;
mod qualification;
use mappings::resident_uses;
pub(super) use material::Material;

#[derive(Default)]
pub(super) struct StableCache {
    pub directories: super::descriptors::Directories,
    pub native_rows: NativeRows,
    constants: VecDeque<([u8; 32], PhysicalSlice)>,
    samplers: VecDeque<([u8; 44], Sampler)>,
    compute: HashMap<[u8; 32], Vec<InstalledCompute>>,
    installed_compute: VecDeque<([u8; 32], Arc<[BindingLayout]>)>,
}

#[derive(Default)]
pub(super) struct NativeRows {
    pub classified: u64,
    pub lent: u64,
    pub expanded: u64,
}

struct InstalledCompute {
    layout: Arc<[BindingLayout]>,
    pipeline: Pipeline,
    startup: bool,
}

impl StableCache {
    pub(super) fn compute_pipeline(
        &mut self,
        device: &Device,
        artifact: &n::Artifact,
        stage_layout: &Arc<[BindingLayout]>,
        stage: nvn::graphics::DeviceShaderStage<'_>,
    ) -> Result<Pipeline, BootFault> {
        let identity = artifact.fingerprint;
        if let Some(installed) = self.compute.get_mut(&identity).and_then(|entries| {
            entries.iter_mut().find(|entry| {
                Arc::ptr_eq(&entry.layout, stage_layout) || &entry.layout == stage_layout
            })
        }) {
            if std::mem::take(&mut installed.startup) {
                eprintln!(
                    "native.startup compute PSO consumed artifact={}",
                    super::startup::hex(identity)
                );
            }
            return Ok(installed.pipeline.clone());
        }
        let pipeline = device
            .compute_artifact(&stage, stage_layout, &artifact.fingerprint)
            .map_err(fault)?;
        self.publish_compute(identity, Arc::clone(stage_layout), pipeline.clone(), false);
        Ok(pipeline)
    }

    pub(super) fn publish_compute(
        &mut self,
        identity: [u8; 32],
        layout: Arc<[BindingLayout]>,
        pipeline: Pipeline,
        startup: bool,
    ) {
        let entries = self.compute.entry(identity).or_default();
        if entries.iter().any(|entry| entry.layout == layout) {
            return;
        }
        entries.push(InstalledCompute {
            layout: Arc::clone(&layout),
            pipeline,
            startup,
        });
        self.installed_compute.push_back((identity, layout));
        if self.installed_compute.len() > CACHE_ENTRIES {
            let (identity, layout) = self.installed_compute.pop_front().unwrap();
            let entries = self.compute.get_mut(&identity).unwrap();
            entries.retain(|entry| !Arc::ptr_eq(&entry.layout, &layout));
            if entries.is_empty() {
                self.compute.remove(&identity);
            }
        }
    }
}
const CACHE_ENTRIES: usize = 256;

fn cached<K: Eq, V: Clone>(
    cache: &mut VecDeque<(K, V)>,
    key: K,
    create: impl FnOnce() -> Result<V, BootFault>,
) -> Result<V, BootFault> {
    let entry = if let Some(index) = cache.iter().position(|(candidate, _)| *candidate == key) {
        cache.remove(index).unwrap()
    } else {
        (key, create()?)
    };
    let value = entry.1.clone();
    cache.push_front(entry);
    if cache.len() > CACHE_ENTRIES {
        cache.pop_back();
    }
    Ok(value)
}

pub(crate) struct StagePacket {
    pub null_checks: Arc<[nvn::NullCheck]>,
    pub artifact: Arc<n::Artifact>,
    graphics_request: Option<[u8; 32]>,
    pub root: u64,
    pub uses: Arc<[PhysicalUse]>,
    pub layout: Arc<[BindingLayout]>,
    pub materials: Arc<[DescriptorMaterial]>,
    pub qualifiers: Arc<[Arc<dyn nvn::TextureQualifier>]>,
    pub indirect_driver: Option<PhysicalSlice>,
    pub indirect_first_group: Option<PhysicalSlice>,
    pub subgroup32: bool,
    pub holes: Vec<nvn::MapVacancy>,
    has_guest_mappings: bool,
    witnesses: Arc<[DescriptorWitness]>,
    pub pointers: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub(super) scene: Option<Box<scene::Original>>,
    pub(super) scene_origin_reader: bool,
    pub(crate) fade_operand: Option<Box<nvn::scene::FadeOperand>>,
}

impl StagePacket {
    pub fn graphics_request(&self) -> Option<[u8; 32]> {
        self.graphics_request
    }

    pub fn descriptor_witnesses(&self) -> &[DescriptorWitness] {
        &self.witnesses
    }

    pub fn descriptors(&self) -> &[Descriptor] {
        self.materials
            .first()
            .map_or(&[], DescriptorMaterial::descriptors)
    }

    pub fn single_stage(&self) -> nvn::ShaderPacket {
        let mut roots = [0; n::STAGE_COUNT];
        roots[self.artifact.stage.native_index()] = self.root;
        nvn::ShaderPacket {
            null_checks: self.null_checks.clone(),
            roots,
            uses: Arc::clone(&self.uses),
            materials: Arc::clone(&self.materials),
            qualifiers: Arc::clone(&self.qualifiers),
        }
    }

    pub fn stage(&self) -> nvn::graphics::DeviceShaderStage<'_> {
        nvn::graphics::DeviceShaderStage {
            stage: graphics::stage_flags(self.artifact.stage),
            spirv: &self.artifact.spirv,
            specialization: &[],
            subgroup32: self.subgroup32,
            full_subgroups: self.artifact.interface.required_features.cooperative_matrix,
        }
    }
}

impl Recipe {
    pub(super) fn packet(
        &mut self,
        cache: &mut StableCache,
        device: &mut Device,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let revision = device.mapping_revision();
        if let Some((bound, packet)) = &self.resident
            && (*bound == revision || !packet.has_guest_mappings)
            && packet.holes.iter().all(nvn::MapVacancy::current)
        {
            return Ok(Arc::clone(packet));
        }
        let packet = Arc::new(self.materialize(cache, device)?);
        self.resident = Some((revision, Arc::clone(&packet)));
        Ok(packet)
    }

    fn materialize(
        &self,
        cache: &mut StableCache,
        device: &mut Device,
    ) -> Result<StagePacket, BootFault> {
        let mut uses = Vec::new();
        let mut guest_ranges = HashMap::new();
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut indirect_driver = None;
        let mut seed = Seed::new();
        let mut offsets = [None; n::CBUF_COUNT];
        let mut has_guest_mappings = !self.windows.is_empty();
        let diagnostic_source = device
            .scene_window_trace_enabled()
            .then(|| self.source.identity());
        let mut fade_operand = None;
        for (slot, bank) in self.banks.banks.iter().enumerate() {
            let slice = match bank {
                Bank::Empty => continue,
                Bank::Guest(range) if range.address == 0 || range.size == 0 => continue,
                Bank::Guest(range) => {
                    has_guest_mappings = true;
                    let mut parts = resident_uses(
                        device,
                        &mut guest_ranges,
                        &mut uses,
                        *range,
                        false,
                        &mut holes,
                    )?;
                    let Some((part, position)) = parts.next() else {
                        continue;
                    };
                    // A user uniform reads zero past its *declared* end.
                    // Shortening it to a resident prefix would hide faults.
                    if part != *range || parts.next().is_some() {
                        return Err(fault(("fragmented NVN shader constant bank", slot, range)));
                    }
                    let slice = &uses[position].range;
                    constants[slot] = constant(slice.address(), slice.size())?;
                    if slot == 7 && diagnostic_source == Some(nvn::scene::FADE_FRAGMENT) {
                        fade_operand =
                            slice.slice(0, 44).ok().map(|data| nvn::scene::FadeOperand {
                                guest: range.address,
                                data,
                            });
                    }
                    continue;
                }
                Bank::Bytes(bytes) if slot == 0 && self.driver_patch.is_some() => {
                    // Buffer survives queue execution and is patched from the
                    // indirect argument on GPU before each consuming dispatch.
                    let (offset, size) = self.driver_patch.unwrap();
                    let slice = device.private_data(bytes).map_err(fault)?;
                    indirect_driver = Some(slice.slice(offset, size).map_err(fault)?);
                    slice
                }
                Bank::Bytes(bytes) => {
                    offsets[slot] = Some(seed.add(bytes));
                    continue;
                }
                Bank::Source { offset, len } => {
                    cached(&mut cache.constants, self.source.identity(), || {
                        let data = self
                            .source
                            .code()
                            .get(*offset..offset + len)
                            .ok_or_else(|| fault("source constant-bank span"))?;
                        device.constant(data).map_err(fault)
                    })?
                }
            };
            constants[slot] = constant(slice.address(), slice.size())?;
            uses.push(PhysicalUse {
                range: slice,
                write: false,
            });
        }
        let mut windows = Vec::with_capacity(self.windows.len());
        for window in &self.windows {
            for (range, index) in resident_uses(
                device,
                &mut guest_ranges,
                &mut uses,
                window.range,
                window.access & n::ACCESS_WRITE != 0,
                &mut holes,
            )? {
                windows.push(ResolvedWindow {
                    range,
                    physical: uses[index].range.address(),
                    access: window.access,
                });
            }
        }
        let spans = roots::disjoint(&windows);
        if diagnostic_source == Some(nvn::scene::FADE_VERTEX) {
            fade_operand = fade::vertex(self, &spans, &uses);
        }
        let memory_offset = seed.add(&roots::span_bytes(&spans));
        let hints = roots::hint_spans(&self.hint_pointers, &spans);
        let hint_offset = seed.add(&roots::span_bytes(&hints));
        let mut memory = (0, 0);
        let mut hint_address = 0;
        let mut null_checks = Vec::new();
        let image = self.material.lookup(
            self.runtime_directory,
            &mut cache.directories,
            device,
            &mut uses,
            &mut null_checks,
        )?;
        has_guest_mappings |= !null_checks.is_empty();
        if !seed.bytes.is_empty() {
            let slice = device.constant(&seed.bytes).map_err(fault)?;
            for (slot, offset) in offsets
                .into_iter()
                .enumerate()
                .filter_map(|(slot, offset)| offset.map(|r| (slot, r)))
            {
                constants[slot] = constant(slice.address() + offset.0, offset.1)?;
            }
            if memory_offset.1 != 0 {
                memory = (slice.address() + memory_offset.0, spans.len() as u32);
            }
            if hint_offset.1 != 0 {
                hint_address = slice.address() + hint_offset.0;
            }
            uses.push(PhysicalUse {
                range: slice,
                write: false,
            });
        }

        let stage = graphics::stage_flags(self.artifact.stage);
        let (fault_address, tagged) = device.fault_lane(&self.source.identity()).map_err(fault)?;
        if tagged {
            let ranges: Vec<_> = spans.iter().map(|s| (s.guest, s.bytes, s.access)).collect();
            eprintln!(
                "nvn.fault_packet source={} roots={:x?} requested={:x?} resident={ranges:x?}",
                super::startup::hex(self.source.identity()),
                self.hint_pointers,
                self.windows
            );
        }
        let mut state = roots::state(constants, memory, image, fault_address, self.words);
        state.hint_address = hint_address;
        state.hint_count = hints.len() as u32;
        if !hints.is_empty() {
            platform::frame_trace::event(
                "nvn_root_hints",
                format_args!(
                    "stage={:?} slots={} populated={} spans={}",
                    self.artifact.stage,
                    hints.len(),
                    hints.iter().filter(|h| h.bytes != 0).count(),
                    spans.len()
                ),
            );
        }
        let root_bytes = roots::words(state.words());
        let root = if self.patch_first_group {
            device.private_data(&root_bytes)
        } else {
            device.constant(&root_bytes)
        }
        .map_err(fault)?;
        let indirect_first_group = self
            .patch_first_group
            .then(|| root.slice(83 * 4, 4))
            .transpose()
            .map_err(fault)?;
        let address = root.address();
        uses.push(PhysicalUse {
            range: root,
            write: false,
        });
        let scene_origin_reader = self.artifact.stage == n::Stage::Fragment
            && self.source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE;
        let scene_stage = self.source.scene_postprocess_stage().map_err(fault)?;
        let defer = self.runtime_directory
            && device.caps().partial_descriptors
            && !scene_origin_reader
            && scene_stage.is_none();
        let native = self.material.native(cache, device, defer)?;
        let materials = native.materials.clone();
        let qualifiers: Arc<[Arc<dyn nvn::TextureQualifier>]> = native
            .selector
            .as_ref()
            .and_then(|selector| selector.bind(self, &constants, &spans))
            .map_or_else(Arc::default, |qualifier| Arc::<[_]>::from([qualifier]));
        if let Some(material) = materials.first()
            && material.texture_accesses().len() + material.ordered_count() >= 64
            && std::env::var_os("ZELDA_TRACE_WIDE_TEXTURE_SELECTION").is_some()
        {
            eprintln!(
                "nvn.stage_material material={:x} source={} rows={} ordered={} deferred={} selector={} bound={}",
                material.identity(),
                super::startup::hex(self.source.identity()),
                material.texture_accesses().len(),
                material.ordered_count(),
                material.deferred_count(),
                native.selector.is_some(),
                !qualifiers.is_empty()
            );
        }
        let scene =
            scene_stage.map(|stage| scene::Original::retain(stage, &self.banks, state, spans));
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|h| h.identity());
        Ok(StagePacket {
            null_checks: null_checks.into(),
            holes,
            artifact: Arc::clone(&self.artifact),
            graphics_request: self.graphics_request,
            root: address,
            uses: uses.into(),
            layout: self.layout.clone(),
            materials,
            qualifiers,
            indirect_driver,
            indirect_first_group,
            subgroup32: device.caps().subgroup32_stages.contains(stage),
            has_guest_mappings,
            witnesses: Arc::clone(&self.witnesses),
            pointers: self.pointer_witness.clone(),
            scene,
            scene_origin_reader,
            fade_operand: fade_operand.map(Box::new),
        })
    }
}

fn constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    Ok(n::ConstantBank {
        address,
        bytes: u32::try_from(bytes).map_err(fault)?,
        flags: n::ACCESS_READ,
    })
}

struct Seed {
    bytes: Vec<u8>,
}

impl Seed {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn add(&mut self, bytes: &[u8]) -> (u64, u64) {
        if bytes.is_empty() {
            return (0, 0);
        }
        let offset = self.bytes.len().next_multiple_of(16);
        self.bytes.resize(offset, 0);
        self.bytes.extend(bytes);
        (offset as u64, bytes.len() as u64)
    }
}
