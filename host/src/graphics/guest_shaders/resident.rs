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
use crate::graphics::native_backend::Preparation as Device;
use nvn::{
    BindingLayout, Descriptor, DescriptorMaterial, DescriptorValue, PhysicalSlice, PhysicalUse,
    Pipeline, Sampler,
};
use std::collections::VecDeque;
mod constants;
mod fade;
mod mappings;
mod material;
mod qualification;
mod root_data;
use mappings::resident_uses;
pub(super) use material::Material;

#[derive(Default)]
pub(super) struct StableCache {
    pub directories: super::descriptors::Directories,
    pub native_rows: NativeRows,
    constant_reads: constants::Counters,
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
    mappings: Box<[nvn::MapWitness]>,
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
        records: &nvn::RecordingPool,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let revision = device.mapping_revision();
        if let Some((bound, packet)) = &mut self.resident {
            let current =
                *bound == revision || packet.mappings.iter().all(nvn::MapWitness::current);
            let holes = packet.holes.iter().all(nvn::MapVacancy::current);
            if *bound != revision {
                platform::frame_trace::event(
                    "nvn_stage_mapping_revision",
                    format_args!(
                        "packet={} previous={bound} revision={revision} current={current} holes={holes} owners={}",
                        Arc::as_ptr(packet) as usize,
                        packet.mappings.len(),
                    ),
                );
            }
            if current && holes {
                *bound = revision;
                return Ok(Arc::clone(packet));
            }
        }
        let packet = Arc::new(self.materialize(cache, device, records)?);
        self.resident = Some((revision, Arc::clone(&packet)));
        Ok(packet)
    }

    fn materialize(
        &self,
        cache: &mut StableCache,
        device: &mut Device,
        records: &nvn::RecordingPool,
    ) -> Result<StagePacket, BootFault> {
        let mut uses = Vec::new();
        let mut guest_ranges = HashMap::new();
        let mut holes = Vec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut indirect_driver = None;
        let mut embedded = Vec::new();
        let diagnostic_source = device
            .scene_window_trace_enabled()
            .then(|| self.source.identity());
        let scene_stage = self.source.scene_postprocess_stage().map_err(fault)?;
        let mut fade_operand = None;
        for (slot, bank) in self.banks.banks.iter().enumerate() {
            let slice = match bank {
                Bank::Empty => continue,
                Bank::Guest(range) if range.address == 0 || range.size == 0 => continue,
                Bank::Guest(range) => {
                    let Some(slice) = constants::binding(device, slot, *range, &mut holes)? else {
                        continue;
                    };
                    // A user uniform reads zero past its *declared* end.
                    // Its ABI and mapping incarnation stay full even when only
                    // a compiler-proven prefix needs visibility and alias order.
                    constants[slot] = constant(slice.address(), slice.size())?;
                    let fade_fragment =
                        slot == 7 && diagnostic_source == Some(nvn::scene::FADE_FRAGMENT);
                    if fade_fragment {
                        fade_operand =
                            slice.slice(0, 44).ok().map(|data| nvn::scene::FadeOperand {
                                guest: range.address,
                                data,
                            });
                    }
                    let bytes = constants::read_prefix(
                        &self.artifact.interface.constants,
                        slot,
                        slice.size(),
                        scene_stage.is_some() || fade_fragment,
                    );
                    // Do not put a clipped bank in guest_ranges. Another bank
                    // or global window can need its own larger original owner.
                    uses.push(PhysicalUse {
                        range: slice.slice(0, bytes).map_err(fault)?,
                        write: false,
                    });
                    cache.constant_reads.record(slice.size(), bytes);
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
                    if !bytes.is_empty() {
                        embedded.push((slot, bytes.clone()));
                    }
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
        let mut null_checks = Vec::new();
        let image = self.material.lookup(
            self.runtime_directory,
            &mut cache.directories,
            device,
            &mut uses,
            &mut null_checks,
        )?;
        let stage = graphics::stage_flags(self.artifact.stage);
        let (fault_address, tagged) = device.fault_lane(&self.source.identity()).map_err(fault)?;
        let fade_vertex = diagnostic_source == Some(nvn::scene::FADE_VERTEX);
        let layout = root_data::Roots::new(
            roots::state(constants, (0, 0), image, fault_address, self.words),
            embedded,
            windows,
            self.hint_pointers.clone(),
        );
        let capacity = layout.capacity();
        let async_work = scene_stage.is_none()
            && !fade_vertex
            && !tagged
            && layout.window_count() >= 8
            && capacity <= 128 * 1024;
        let spans = root_data::Spans::default();
        let publish_spans = spans.clone();
        let scene_state = scene_stage.map(|_| Arc::new(std::sync::OnceLock::new()));
        let publish_scene = scene_state.clone();
        let root = device
            .prepare_shader_data(
                capacity,
                self.patch_first_group,
                async_work.then_some(records),
                move |address| {
                    let (bytes, state, spans) = layout.pack(address)?;
                    if let Some(scene) = publish_scene {
                        let _ = scene.set(state);
                    }
                    let _ = publish_spans.set(spans);
                    Ok(bytes)
                },
            )
            .map_err(fault)?;
        if fade_vertex {
            fade_operand = fade::vertex(self, spans.get().unwrap(), &uses);
        }
        if tagged {
            let ranges: Vec<_> = spans
                .get()
                .unwrap()
                .iter()
                .map(|s| (s.guest, s.bytes, s.access))
                .collect();
            eprintln!(
                "nvn.fault_packet source={} roots={:x?} requested={:x?} resident={ranges:x?}",
                super::startup::hex(self.source.identity()),
                self.hint_pointers,
                self.windows
            );
        }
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
        let defer = self.runtime_directory
            && device.caps().partial_descriptors
            && !scene_origin_reader
            && scene_stage.is_none();
        let native = self.material.native(cache, device, defer)?;
        let materials = native.materials.clone();
        let qualifiers: Arc<[Arc<dyn nvn::TextureQualifier>]> = native
            .selector
            .as_ref()
            .and_then(|selector| selector.bind(self, &constants, spans.clone()))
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
        let scene = scene_stage.map(|stage| {
            let state = scene_state.unwrap().get().unwrap().clone();
            scene::Original::retain(stage, &self.banks, state, spans.get().unwrap().to_vec())
        });
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|h| h.identity());
        let mut mappings: Vec<_> = uses
            .iter()
            .flat_map(|usage| usage.range.mapping_witnesses())
            .chain(
                null_checks
                    .iter()
                    .flat_map(|check| check.mapping_witnesses()),
            )
            .collect();
        mappings.sort_unstable_by_key(nvn::MapWitness::identity);
        mappings.dedup_by_key(|witness| witness.identity());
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
            mappings: mappings.into_boxed_slice(),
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
