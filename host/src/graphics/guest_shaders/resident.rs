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
pub(super) use inputs::{Operands, PacketInputs};
mod fade;
mod mappings;
mod material;
mod qualification;
pub(super) use qualification::Program as QualificationProgram;
mod publication;
mod root_data;
pub(super) use material::Material;
pub(super) use publication::{PacketBuild, Publication};

mod cache;
pub(super) use cache::{NativeCache, NativeRows, StableCache};

pub(crate) struct StagePacket {
    physical: Arc<PhysicalPacket>,
    witnesses: Arc<[DescriptorWitness]>,
    pub pointers: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
}
impl std::ops::Deref for StagePacket {
    type Target = PhysicalPacket;
    fn deref(&self) -> &Self::Target {
        &self.physical
    }
}
pub(crate) struct PhysicalPacket {
    pub diagnostic_sources: Option<Arc<[[u8; 32]]>>,
    pub null_checks: Arc<[nvn::NullCheck]>,
    pub artifact: Arc<n::Artifact>,
    graphics_request: Option<[u8; 32]>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub root: u64,
    pub readonly_storage: Option<Arc<dyn nvn::ReadonlyStorageStage>>,
    pub uses: Arc<[PhysicalUse]>,
    pub layout: nvn::DescriptorLayout,
    pub materials: Arc<[DescriptorMaterial]>,
    pub qualifiers: Arc<[Arc<dyn nvn::TextureQualifier>]>,
    pub indirect_driver: Option<PhysicalSlice>,
    pub indirect_first_group: Option<PhysicalSlice>,
    pub subgroup32: bool,
    pub holes: Vec<nvn::MapVacancy>,
    pub(super) scene: Option<Box<scene::Original>>,
    pub(super) scene_origin_reader: bool,
    pub(crate) fade_operand: Option<Box<nvn::scene::FadeOperand>>,
    pub(crate) world_c3: (u64, u32),
}

impl StagePacket {
    pub fn same_physical(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.physical, &other.physical)
    }

    fn admitted(physical: Arc<PhysicalPacket>, input: &PacketInputs<'_>) -> Arc<Self> {
        Arc::new(Self {
            physical,
            witnesses: input.witnesses.clone(),
            pointers: input.pointer_witness.clone(),
        })
    }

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
            readonly_storage: self
                .readonly_storage
                .clone()
                .map(|stage| Arc::from([stage])),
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
        _records: Option<&nvn::RecordingPool>,
    ) -> Result<Arc<StagePacket>, BootFault> {
        self.resident
            .lock()
            .map_err(fault)?
            .packet(&PacketInputs::from(self), cache, device)
            .map(|(packet, _)| packet)
    }
}

fn constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    Ok(n::ConstantBank {
        address,
        bytes: u32::try_from(bytes).map_err(fault)?,
        flags: n::ACCESS_READ,
    })
}
