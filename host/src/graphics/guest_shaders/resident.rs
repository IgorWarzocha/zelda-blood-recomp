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
    Descriptor, DescriptorMaterial, DescriptorValue, PhysicalSlice, PhysicalUse, Pipeline, Sampler,
};
use std::collections::VecDeque;
mod constants;
mod inputs;
pub(super) use inputs::PacketInputs;
mod fade;
mod mappings;
mod material;
mod qualification;
pub(super) use qualification::Program as QualificationProgram;
mod root_data;
use mappings::resident_uses;
pub(super) use material::Material;

mod cache;
pub(super) use cache::{NativeCache, NativeRows, StableCache};

pub(crate) struct StagePacket {
    pub diagnostic_sources: Option<Arc<[[u8; 32]]>>,
    pub null_checks: Arc<[nvn::NullCheck]>,
    pub artifact: Arc<n::Artifact>,
    graphics_request: Option<[u8; 32]>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub root: u64,
    pub uses: Arc<[PhysicalUse]>,
    pub layout: nvn::DescriptorLayout,
    pub materials: Arc<[DescriptorMaterial]>,
    pub qualifiers: Arc<[Arc<dyn nvn::TextureQualifier>]>,
    pub indirect_driver: Option<PhysicalSlice>,
    pub indirect_first_group: Option<PhysicalSlice>,
    pub subgroup32: bool,
    pub holes: Vec<nvn::MapVacancy>,
    witnesses: Arc<[DescriptorWitness]>,
    pub pointers: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub(super) scene: Option<Box<scene::Original>>,
    pub(super) scene_origin_reader: bool,
    pub(crate) fade_operand: Option<Box<nvn::scene::FadeOperand>>,
}

/// Only a packet retained for a second admission needs its own mapping proof.
/// Sealed-plan invocations lend the original PhysicalSlices once to recording.
pub(super) struct RetainedPacket {
    revision: u64,
    packet: Arc<StagePacket>,
    mappings: Box<[nvn::MapWitness]>,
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
            diagnostic_sources: self.diagnostic_sources.clone(),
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
        &self,
        cache: &NativeCache,
        device: &mut Device,
        records: Option<&nvn::RecordingPool>,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let revision = device.mapping_revision();
        let mut resident = self.resident.lock().map_err(fault)?;
        if let Some(slot) = &mut *resident {
            let current =
                slot.revision == revision || slot.mappings.iter().all(nvn::MapWitness::current);
            let holes = slot.packet.holes.iter().all(nvn::MapVacancy::current);
            if slot.revision != revision {
                platform::frame_trace::event(
                    "nvn_stage_mapping_revision",
                    format_args!(
                        "packet={} previous={} revision={revision} current={current} holes={holes} owners={}",
                        Arc::as_ptr(&slot.packet) as usize,
                        slot.revision,
                        slot.mappings.len(),
                    ),
                );
            }
            if current && holes {
                slot.revision = revision;
                return Ok(slot.packet.clone());
            }
        }
        let packet = Arc::new(PacketInputs::from(self).materialize(cache, device, records)?);
        let mut mappings: Vec<_> = packet
            .uses
            .iter()
            .flat_map(|usage| usage.range.mapping_witnesses())
            .chain(
                packet
                    .null_checks
                    .iter()
                    .flat_map(|check| check.mapping_witnesses()),
            )
            .collect();
        mappings.sort_unstable_by_key(nvn::MapWitness::identity);
        mappings.dedup_by_key(|witness| witness.identity());
        *resident = Some(RetainedPacket {
            revision,
            packet: packet.clone(),
            mappings: mappings.into_boxed_slice(),
        });
        Ok(packet)
    }
}

impl PacketInputs<'_> {
    pub(in crate::graphics::guest_shaders) fn materialize(
        &self,
        cache: &NativeCache,
        device: &mut Device,
        records: Option<&nvn::RecordingPool>,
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
        let mut bank_slots = self
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        while bank_slots != 0 {
            let slot = bank_slots.trailing_zeros() as usize;
            bank_slots &= bank_slots - 1;
            let bank = &self.banks.banks[slot];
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
                    let slice = device.private_data(&bytes.dense()).map_err(fault)?;
                    indirect_driver = Some(slice.slice(offset, size).map_err(fault)?);
                    slice
                }
                Bank::Bytes(bytes) => {
                    if bytes.len() != 0 {
                        embedded.push((slot, bytes.clone()));
                    }
                    continue;
                }
                Bank::Source { offset, len } => {
                    cache.constant(self.source, *offset, *len, device)?
                }
            };
            constants[slot] = constant(slice.address(), slice.size())?;
            uses.push(PhysicalUse {
                range: slice,
                write: false,
            });
        }
        let mut windows = Vec::with_capacity(self.windows.len());
        for window in self.windows {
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
            &cache.directories,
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
            self.hint_pointers.to_vec(),
            self.bank_plan,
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
                async_work.then_some(records).flatten(),
                move |address, bytes| {
                    let (state, spans) = layout.write(address, bytes)?;
                    if let Some(scene) = publish_scene {
                        let _ = scene.set(state);
                    }
                    let _ = publish_spans.set(spans);
                    Ok(())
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
        Ok(StagePacket {
            diagnostic_sources: tagged.then(|| Arc::from([self.source.identity()])),
            null_checks: null_checks.into(),
            holes,
            artifact: Arc::clone(self.artifact),
            graphics_request: self.graphics_request,
            rate_selector: self.rate_selector,
            root: address,
            uses: uses.into(),
            layout: self.layout.clone(),
            materials,
            qualifiers,
            indirect_driver,
            indirect_first_group,
            subgroup32: device.caps().subgroup32_stages.contains(stage),
            witnesses: Arc::clone(self.witnesses),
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
