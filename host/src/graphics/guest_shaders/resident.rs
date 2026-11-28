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
mod constants;
mod inputs;
pub(super) use inputs::{Operands, PacketInputs};
mod fade;
mod mappings;
mod material;
mod qualification;
pub(super) use qualification::Program as QualificationProgram;
mod publication;
mod root_data;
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
    pub(crate) fade_operand: Option<Box<nvn::scene::FadeOperand>>,
    pub(crate) world_c3: (u64, u32),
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
