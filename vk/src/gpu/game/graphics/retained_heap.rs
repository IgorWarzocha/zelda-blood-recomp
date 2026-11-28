//! The retained graphics ABI maps set-zero bindings to per-launch byte offsets.
mod array;
mod binding_array;
mod encode;
mod indexed;
mod product;
pub use product::GraphicsHeapBindingProduct;
pub(in crate::gpu::game) mod resident;
mod snapshot;
pub use array::{GraphicsHeapArray, GraphicsHeapArrayOwner};
pub use binding_array::GraphicsHeapBindingArray;
pub use encode::HeapDescriptor;
pub use snapshot::{GraphicsHeapIdentity, GraphicsHeapSnapshot};

use super::{super::submission::DeviceLifetime, RetainedDevice};
use crate::{
    Error,
    gpu::descriptor_heap::{Mapping, Properties},
};
use ash::vk;
use std::{collections::BTreeMap, sync::Arc};

pub(super) const NATIVE_HEAP_BASE: u32 = 64;
pub(super) const NATIVE_HEAP_END: u64 = 128;

fn stage_index(stage: vk::ShaderStageFlags) -> Result<usize, Error> {
    match stage {
        vk::ShaderStageFlags::VERTEX => Ok(0),
        vk::ShaderStageFlags::TESSELLATION_CONTROL => Ok(1),
        vk::ShaderStageFlags::TESSELLATION_EVALUATION => Ok(2),
        vk::ShaderStageFlags::GEOMETRY => Ok(3),
        vk::ShaderStageFlags::FRAGMENT => Ok(4),
        vk::ShaderStageFlags::COMPUTE => Ok(5),
        vk::ShaderStageFlags::TASK_EXT => Ok(6),
        vk::ShaderStageFlags::MESH_EXT => Ok(7),
        _ => Err(Error::Pipeline),
    }
}

const STAGES: usize = 8;
const RECORD_BYTES: u32 = 8;

/// Device-qualified canonical shader mappings. Counts and resource identities
/// are launch facts; neither is part of a graphics executable's heap ABI.
#[derive(Clone)]
pub struct GraphicsHeapPlan(Arc<Plan>);

struct Plan {
    owner: Arc<DeviceLifetime>,
    mappings: [Vec<Mapping>; STAGES],
    stages: vk::ShaderStageFlags,
    bindings: BTreeMap<u32, Binding>,
    resources: bool,
    samplers: bool,
    resident: Option<Arc<resident::ResidentHeap>>,
}

struct Binding {
    kind: vk::DescriptorType,
    record: u32,
    size: u64,
    alignment: u64,
    push: u32,
}

impl RetainedDevice {
    /// Compile the SPIR-V's existing set-zero binding numbers, not an alternate
    /// set layout. A binding shared by stages must have the same descriptor kind.
    /// Supported kinds are separate sampled/storage images and samplers, plus
    /// ordinary uniform/storage buffers. Combined and texel kinds are rejected.
    pub fn graphics_heap_plan(
        &self,
        rows: &[(vk::ShaderStageFlags, u32, vk::DescriptorType)],
    ) -> Result<GraphicsHeapPlan, Error> {
        let props = &self.graphics_heap()?.properties;
        let mut schema = BTreeMap::new();
        let mut stages = vk::ShaderStageFlags::empty();
        for &(stage, binding, kind) in rows {
            stage_index(stage)?;
            if stage == vk::ShaderStageFlags::COMPUTE {
                return Err(Error::Unsupported);
            }
            let (expected_kind, users) = schema
                .entry(binding)
                .or_insert((kind, vk::ShaderStageFlags::empty()));
            if *expected_kind != kind || users.contains(stage) {
                return Err(Error::Pipeline);
            }
            *users |= stage;
            stages |= stage;
        }

        let push_bytes = (schema.len() as u64)
            .checked_mul(8)
            .and_then(|n| n.checked_add(u64::from(NATIVE_HEAP_BASE)))
            .ok_or(Error::Memory)?;
        let resident = if !schema.is_empty() && push_bytes <= props.max_push_data {
            match self.resident_heap() {
                Ok(heap) => Some(heap),
                Err(Error::Memory) => {
                    eprintln!("vk.resident_heap fallback=allocation");
                    None
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let mut mappings: [Vec<_>; STAGES] = std::array::from_fn(|_| Vec::new());
        let mut bindings = BTreeMap::new();
        let (mut resources, mut samplers) = (false, false);
        for (index, (binding, (kind, users))) in schema.into_iter().enumerate() {
            let record = u32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(RECORD_BYTES))
                .ok_or(Error::Memory)?;
            let (size, alignment) = descriptor_geometry(props, kind)?;
            samplers |= kind == vk::DescriptorType::SAMPLER;
            resources |= kind != vk::DescriptorType::SAMPLER;
            let mut users = users.as_raw();
            while users != 0 {
                let stage = users.trailing_zeros();
                users &= users - 1;
                mappings[stage as usize].push(if resident.is_some() {
                    Mapping::indirect_array(
                        binding,
                        kind,
                        NATIVE_HEAP_BASE + index as u32 * 8,
                        props,
                    )?
                } else {
                    Mapping::indirect_at(
                        binding,
                        kind,
                        NATIVE_HEAP_BASE + stage * 8,
                        record,
                        props,
                    )?
                });
            }
            bindings.insert(
                binding,
                Binding {
                    kind,
                    record,
                    size,
                    alignment,
                    push: NATIVE_HEAP_BASE + index as u32 * 8,
                },
            );
        }
        Ok(GraphicsHeapPlan(Arc::new(Plan {
            owner: self.owner.clone(),
            mappings,
            stages,
            bindings,
            resources,
            samplers,
            resident,
        })))
    }
}

impl GraphicsHeapPlan {
    pub fn uses_resident_heap(&self) -> bool {
        self.0.resident.is_some()
    }

    pub(super) fn check_pipeline(
        &self,
        device: &ash::Device,
        stages: &[super::DeviceShaderStage<'_>],
    ) -> Result<(), vk::Result> {
        let mask = stages
            .iter()
            .fold(vk::ShaderStageFlags::empty(), |mask, s| mask | s.stage);
        if self.0.owner.logical.device.handle() != device.handle() || !mask.contains(self.0.stages)
        {
            return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
        }
        for s in stages {
            if s.stage == vk::ShaderStageFlags::COMPUTE || stage_index(s.stage).is_err() {
                return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
            }
        }
        Ok(())
    }

    pub(super) fn mappings(&self, stage: vk::ShaderStageFlags) -> &[Mapping] {
        &self.0.mappings[stage.as_raw().trailing_zeros() as usize]
    }
}

fn descriptor_geometry(props: &Properties, kind: vk::DescriptorType) -> Result<(u64, u64), Error> {
    use vk::DescriptorType as T;
    let (size, alignment) = match kind {
        T::SAMPLED_IMAGE | T::STORAGE_IMAGE => (props.image_size, props.image_descriptor_alignment),
        T::SAMPLER => (props.sampler_size, props.sampler_descriptor_alignment),
        T::UNIFORM_BUFFER | T::STORAGE_BUFFER => {
            (props.buffer_size, props.buffer_descriptor_alignment)
        }
        _ => return Err(Error::Unsupported),
    };
    if size % alignment != 0 {
        return Err(Error::Unsupported);
    }
    Ok((size, alignment))
}

/// Exact CPU ordinal words, nominated by native admission. The current
/// snapshot still owns table/cell lifetimes and its material owns all targets.
#[derive(Default, Clone)]
pub struct OrdinalOperand {
    pub address: u64,
    pub values: Option<Arc<[(u32, u32)]>>,
}

const TAPE_COMPLETE: usize = 256;
const TAPE_SELECTED: usize = 64;
pub const TAPE_ORDINAL_END: u32 = 2048;
