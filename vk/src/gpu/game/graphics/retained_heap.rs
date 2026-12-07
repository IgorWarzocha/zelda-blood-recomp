//! The retained graphics ABI maps set-zero bindings to per-launch byte offsets.
mod array;
mod binding_array;
mod encode;
mod indexed;
mod product;
pub use product::GraphicsHeapBindingProduct;
pub(in crate::gpu::game) mod resident;
pub use resident::{reserve_image_pool, reserve_image_slots, reserve_sampler_pool};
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
pub(super) const NATIVE_HEAP_END: u64 = 256;
const RECORD_BYTES: u32 = 8;
const FRAGMENT_HEAP_BASE: u32 = NATIVE_HEAP_BASE;
const FRAGMENT_HEAP_SLOTS: usize = 12;
const PRERASTER_HEAP_BASE: u32 = FRAGMENT_HEAP_BASE + FRAGMENT_HEAP_SLOTS as u32 * RECORD_BYTES;
const PRERASTER_HEAP_SLOTS: usize = 8;
const TASK_HEAP_BASE: u32 = PRERASTER_HEAP_BASE + PRERASTER_HEAP_SLOTS as u32 * RECORD_BYTES;
const TASK_HEAP_SLOTS: usize = 4;

#[derive(Clone, Copy)]
enum StageWindow {
    Fragment,
    PreRaster,
    Task,
}

fn stage_window(users: vk::ShaderStageFlags) -> Option<StageWindow> {
    const PRERASTER: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
        vk::ShaderStageFlags::VERTEX.as_raw()
            | vk::ShaderStageFlags::TESSELLATION_CONTROL.as_raw()
            | vk::ShaderStageFlags::TESSELLATION_EVALUATION.as_raw()
            | vk::ShaderStageFlags::GEOMETRY.as_raw()
            | vk::ShaderStageFlags::MESH_EXT.as_raw(),
    );
    if users == vk::ShaderStageFlags::FRAGMENT {
        Some(StageWindow::Fragment)
    } else if users == vk::ShaderStageFlags::TASK_EXT {
        Some(StageWindow::Task)
    } else if !users.is_empty() && (users & !PRERASTER).is_empty() {
        Some(StageWindow::PreRaster)
    } else {
        None
    }
}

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

/// Device-qualified canonical shader mappings. Counts and resource identities
/// are launch facts; neither is part of a graphics executable's heap ABI.
#[derive(Clone)]
pub struct GraphicsHeapPlan(Arc<Plan>);

struct Plan {
    owner: Arc<DeviceLifetime>,
    mappings: [Vec<Mapping>; STAGES],
    stages: vk::ShaderStageFlags,
    bindings: BTreeMap<u32, Binding>,
    push_slots: usize,
    stage_windows: bool,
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
        rows: &[(vk::ShaderStageFlags, u32, vk::DescriptorType, bool)],
    ) -> Result<GraphicsHeapPlan, Error> {
        let props = &self.graphics_heap()?.properties;
        let mut schema = BTreeMap::new();
        let mut stages = vk::ShaderStageFlags::empty();
        for &(stage, binding, kind, runtime) in rows {
            stage_index(stage)?;
            let (expected_kind, users, direct) = schema
                .entry(binding)
                .or_insert((kind, vk::ShaderStageFlags::empty(), runtime));
            if *expected_kind != kind || users.contains(stage) {
                return Err(Error::Pipeline);
            }
            *users |= stage;
            *direct |= runtime;
            stages |= stage;
        }
        if stages.contains(vk::ShaderStageFlags::COMPUTE) && stages != vk::ShaderStageFlags::COMPUTE
        {
            return Err(Error::Pipeline);
        }

        let mut counts = [0usize; 3];
        let mut all_partitioned = true;
        for &(kind, users, _) in schema.values() {
            let _ = kind;
            match stage_window(users) {
                Some(StageWindow::Fragment) => counts[0] += 1,
                Some(StageWindow::PreRaster) => counts[1] += 1,
                Some(StageWindow::Task) => counts[2] += 1,
                None => {
                    all_partitioned = false;
                    break;
                }
            }
        }
        let use_windows = all_partitioned
            && counts[0] <= FRAGMENT_HEAP_SLOTS
            && counts[1] <= PRERASTER_HEAP_SLOTS
            && counts[2] <= TASK_HEAP_SLOTS;

        let mut next = [FRAGMENT_HEAP_BASE, PRERASTER_HEAP_BASE, TASK_HEAP_BASE];
        let mut max_push_end = u64::from(NATIVE_HEAP_BASE);
        let mut entries = Vec::with_capacity(schema.len());
        for (index, (binding, (kind, users, runtime))) in schema.into_iter().enumerate() {
            let push = if use_windows {
                let slot = match stage_window(users).expect("partitioned window") {
                    StageWindow::Fragment => &mut next[0],
                    StageWindow::PreRaster => &mut next[1],
                    StageWindow::Task => &mut next[2],
                };
                let push = *slot;
                *slot += RECORD_BYTES;
                push
            } else {
                u32::try_from(index)
                    .ok()
                    .and_then(|i| i.checked_mul(RECORD_BYTES))
                    .and_then(|offset| NATIVE_HEAP_BASE.checked_add(offset))
                    .ok_or(Error::Memory)?
            };
            max_push_end = max_push_end.max(u64::from(push) + u64::from(RECORD_BYTES));
            entries.push((index, binding, kind, users, push, runtime));
        }

        let resident = if !entries.is_empty() && max_push_end <= props.max_push_data {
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
        let stage_windows = use_windows && (entries.is_empty() || resident.is_some());
        let push_slots = if entries.is_empty() || resident.is_none() {
            entries.len()
        } else {
            ((max_push_end - u64::from(NATIVE_HEAP_BASE)) / u64::from(RECORD_BYTES)) as usize
        };
        let mut mappings: [Vec<_>; STAGES] = std::array::from_fn(|_| Vec::new());
        let mut bindings = BTreeMap::new();
        let (mut resources, mut samplers) = (false, false);
        for (index, binding, kind, users, window_push, runtime) in entries {
            let record = u32::try_from(index)
                .ok()
                .and_then(|index| index.checked_mul(RECORD_BYTES))
                .ok_or(Error::Memory)?;
            let push = if resident.is_some() {
                window_push
            } else {
                NATIVE_HEAP_BASE + record
            };
            let (size, alignment) = descriptor_geometry(props, kind)?;
            samplers |= kind == vk::DescriptorType::SAMPLER;
            resources |= kind != vk::DescriptorType::SAMPLER;
            let mut users = users.as_raw();
            while users != 0 {
                let stage = users.trailing_zeros();
                users &= users - 1;
                let direct = resident.is_some()
                    && runtime
                    && matches!(
                        kind,
                        vk::DescriptorType::SAMPLER
                            | vk::DescriptorType::SAMPLED_IMAGE
                            | vk::DescriptorType::STORAGE_IMAGE
                            | vk::DescriptorType::UNIFORM_TEXEL_BUFFER
                            | vk::DescriptorType::STORAGE_TEXEL_BUFFER
                    );
                mappings[stage as usize].push(if direct {
                    let (origin, stride) =
                        resident::direct_map(props, kind == vk::DescriptorType::SAMPLER)?;
                    Mapping::constant_offset(binding, kind, origin, stride)?
                } else if resident.is_some() {
                    Mapping::indirect_array(binding, kind, push, props)?
                } else {
                    Mapping::indirect_at(
                        binding,
                        kind,
                        NATIVE_HEAP_BASE + stage * RECORD_BYTES,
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
                    push,
                },
            );
        }
        Ok(GraphicsHeapPlan(Arc::new(Plan {
            owner: self.owner.clone(),
            mappings,
            stages,
            bindings,
            push_slots,
            stage_windows,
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

    pub fn uses_stage_windows(&self) -> bool {
        self.0.stage_windows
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
            if stage_index(s.stage).is_err() {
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
