//! Materialize captured stage operands. Root addresses name retained physical
//! slices; recorders consume only the resulting typed buffer/view owners.
use super::{
    banks::Bank,
    pools::CheckedView,
    roots::{self, ResolvedWindow},
    *,
};
use crate::graphics::guest_memory::DescriptorWitness;
use crate::graphics::native_backend::Preparation as Device;
use nvn::{
    Descriptor, DescriptorMaterial, DescriptorValue, PhysicalSlice, PhysicalUse, Pipeline, Sampler,
};
use std::collections::VecDeque;
mod constants {
    //! Keep declared constant-bank bounds separate from required read visibility.
    use super::*;

    /// Resolve the whole bank before slicing its read dependency. A prefix must
    /// retain every original mapping owner, including a currently unread suffix.
    pub(super) fn binding(
        device: &mut Device,
        slot: usize,
        range: Range,
        holes: &mut Vec<nvn::MapVacancy>,
    ) -> Result<Option<PhysicalSlice>, BootFault> {
        match device
            .binding_coverage(range.address, range.size, holes)
            .map_err(fault)?
        {
            nvn::BindingCoverage::Dense((_, slice)) => Ok(Some(slice)),
            nvn::BindingCoverage::Sparse(parts) if parts.is_empty() => Ok(None),
            nvn::BindingCoverage::Sparse(_) => {
                Err(fault(("fragmented NVN shader constant bank", slot, range)))
            }
        }
    }
}
mod inputs {
    //! A materialization borrow over one admitted invocation, independent of recipe retention.
    use super::*;

    /// Original operands of one captured invocation. A procedure can renew one
    /// component without changing the identity of the other two. None of these
    /// owners prove current descriptor eligibility, byte authority or mappings.
    #[derive(Clone)]
    pub(in crate::graphics::guest_shaders) struct Operands {
        pub banks: Arc<Banks>,
        pub windows: Arc<[roots::Window]>,
        pub hints: Arc<[Option<u64>]>,
    }

    pub(in crate::graphics::guest_shaders) struct PacketInputs<'a> {
        pub source: &'a Arc<n::Source>,
        pub analysis: &'a Arc<n::Analysis>,
        pub artifact: &'a Arc<n::Artifact>,
        pub layout: &'a nvn::DescriptorLayout,
        pub graphics_request: Option<[u8; 32]>,
        pub rate_selector: nvn::graphics::rate_palette::Selector,
        pub runtime_directory: bool,
        pub operands: &'a Operands,
        pub pointer_witness: &'a Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
        pub material: &'a Arc<Material>,
        pub words: stages::RootWords,
        pub driver_patch: Option<(u64, u64)>,
        pub patch_first_group: bool,
        pub witnesses: &'a Arc<[DescriptorWitness]>,
        pub bank_plan: Option<crate::graphics::guest_shaders::banks::program::PacketPlan>,
    }

    impl PacketInputs<'_> {
        pub(super) fn omits_first_instance(&self) -> bool {
            self.artifact.stage != n::Stage::Compute
                && !self.artifact.interface.first_instance_constant
        }

        /// Physical mirrors may omit source-proved unused or builtin-supplied words.
        /// The logical driver patch still excludes GPU-produced values from CPU selectors.
        pub(super) fn driver_copy_words(
            &self,
            scene: Result<Option<n::ScenePostprocessStage>, ()>,
            analysis: Option<&n::Analysis>,
        ) -> u8 {
            let Some((offset, size)) = self.driver_patch else {
                return 0;
            };
            let full = match (offset, size) {
                (4, 12) if self.artifact.stage == n::Stage::Compute => {
                    match scene {
                        Ok(Some(stage)) if !scene::uses_indirect_driver_header(stage) => return 0,
                        Ok(Some(_)) | Err(_) => return 0b111,
                        Ok(None) => {}
                    }
                    0b111
                }
                (0x8e0, 12) => 0b111,
                (0x8e0, 20) => 0b1111,
                (0x644, 4) => return u8::from(self.artifact.interface.first_instance_constant),
                _ => return u8::MAX,
            };
            // The original stage template already owns source analysis. Publication
            // lends it only after source/artifact interface compatibility, without
            // a readiness probe, decode lookup or repeated interface comparison.
            analysis.map_or(full, |analysis| {
                let words = if offset == 4 {
                    analysis.compute_group_reads
                } else {
                    analysis.mesh_group_reads
                };
                words & full
            })
        }

        pub(super) fn physical_driver_patch(&self, words: u8) -> Option<(u64, u64)> {
            self.driver_patch.filter(|_| words != 0)
        }
    }
}
pub(super) use inputs::{Operands, PacketInputs};
mod mappings {
    //! Sparse and multi-row intervals keep every exact piece and vacancy.
    //! Each positive affine span can lend its original geometry to the stage.
    use super::*;

    pub(super) struct WindowMapping {
        coverage: nvn::BindingCoverage,
        pub holes: Vec<nvn::MapVacancy>,
        spans: std::sync::OnceLock<Box<[nvn::BindingSpan]>>,
    }

    impl WindowMapping {
        pub fn resolve(device: &Device, range: Range) -> Result<Self, BootFault> {
            let mut holes = Vec::new();
            let coverage = device
                .binding_coverage(range.address, range.size, &mut holes)
                .map_err(fault)?;
            Ok(Self {
                coverage,
                holes,
                spans: Default::default(),
            })
        }

        pub fn into_span(self, device: &Device) -> Result<(nvn::BindingSpan, PhysicalSlice), Self> {
            let nvn::BindingCoverage::Dense((_, slice)) = &self.coverage else {
                return Err(self);
            };
            let Some(row) = slice.binding_span().filter(|row| row.current(device)) else {
                return Err(self);
            };
            let nvn::BindingCoverage::Dense((_, slice)) = self.coverage else {
                unreachable!()
            };
            Ok((row, slice))
        }

        pub fn binding_spans(&self) -> &[nvn::BindingSpan] {
            self.spans.get_or_init(|| {
                self.coverage
                    .slices()
                    .iter()
                    .filter_map(|(_, slice)| slice.binding_span())
                    .collect()
            })
        }

        pub fn pieces(&self) -> impl Iterator<Item = (Range, &PhysicalSlice)> {
            self.coverage.slices().iter().map(|(address, slice)| {
                (
                    Range {
                        address: *address,
                        size: slice.size(),
                    },
                    slice,
                )
            })
        }

        pub fn mappings_current(&self) -> bool {
            self.coverage
                .slices()
                .iter()
                .all(|(_, slice)| slice.mappings_current())
        }
    }
}
mod material;
mod qualification;
pub(super) use qualification::Program as QualificationProgram;
mod publication;
mod root_data {
    //! The source-owned affine directory is shared with late native selection.
    use super::*;
    use std::sync::OnceLock;

    pub(super) type Spans = Arc<OnceLock<Arc<[n::MemorySpan]>>>;
}
pub(super) use material::Material;
pub(super) use publication::Publication;

mod cache;
pub(super) use cache::{NativeCache, NativeRows, StableCache};

pub(crate) struct StagePacket {
    witnesses: Arc<[DescriptorWitness]>,
    pub pointers: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub diagnostic_source: Option<Arc<[u8; 32]>>,
    pub null_checks: Arc<[nvn::NullCheck]>,
    pub artifact: Arc<n::Artifact>,
    graphics_request: Option<[u8; 32]>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub root: u64,
    pub immutable_root: Option<nvn::ImmutableRoot>,
    pub uses: nvn::PhysicalInputs,
    pub layout: nvn::DescriptorLayout,
    pub material: Option<DescriptorMaterial>,
    pub qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
    pub indirect_driver: Option<PhysicalSlice>,
    pub driver_copy_words: u8,
    pub indirect_first_group: Option<PhysicalSlice>,
    pub subgroup32: bool,
    pub holes: Vec<nvn::MapVacancy>,
    pub(super) scene: Option<Box<scene::Original>>,
    pub(super) scene_origin_reader: bool,
}

impl StagePacket {
    pub fn has_scene(&self) -> bool {
        self.scene.is_some()
    }

    pub fn graphics_request(&self) -> Option<[u8; 32]> {
        self.graphics_request
    }

    pub fn descriptor_witnesses(&self) -> &[DescriptorWitness] {
        &self.witnesses
    }

    pub fn descriptors(&self) -> &[Descriptor] {
        self.material
            .as_ref()
            .map_or(&[], DescriptorMaterial::descriptors)
    }

    pub fn single_stage(&self) -> nvn::ShaderPacket {
        let mut roots = [0; n::STAGE_COUNT];
        roots[self.artifact.stage.native_index()] = self.root;
        let mut materials = [const { None }; 8];
        materials[0] = self.material.clone();
        nvn::ShaderPacket {
            diagnostic_sources: self
                .diagnostic_source
                .as_ref()
                .map(|source| Arc::from([**source])),
            null_checks: (!self.null_checks.is_empty())
                .then(|| self.null_checks.clone())
                .into_iter()
                .collect(),
            roots,
            immutable_roots: Default::default(),
            uses: self.uses.clone().into(),
            materials,
            qualifiers: self.qualifier.iter().cloned().collect(),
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

fn constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    Ok(n::ConstantBank {
        address,
        bytes: u32::try_from(bytes).map_err(fault)?,
        flags: n::ACCESS_READ,
    })
}
