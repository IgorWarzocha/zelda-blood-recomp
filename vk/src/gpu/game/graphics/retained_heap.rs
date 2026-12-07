//! Global direct VK_EXT_descriptor_heap ABI v5 plan and fixed indirect bindings.
mod encode;
pub(in crate::gpu::game) mod resident;
pub use encode::HeapDescriptor;
pub use resident::{reserve_image_pool, reserve_image_slots, reserve_sampler_pool};

use super::{super::buffer_pool::Kind, super::submission::DeviceLifetime, RetainedDevice};
use crate::{
    Error,
    gpu::{
        buffer::Buffer,
        descriptor_heap::{Mapping, Properties},
    },
};
use ash::vk;
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
};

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

/// Device-qualified canonical shader mappings for ABI v5 direct heap pipelines.
#[derive(Clone)]
pub struct GraphicsHeapPlan(Arc<Plan>);

struct Plan {
    owner: Arc<DeviceLifetime>,
    mappings: [Vec<Mapping>; STAGES],
    stages: vk::ShaderStageFlags,
    bindings: BTreeMap<u32, Binding>,
    push_slots: usize,
    stage_windows: bool,
    has_indirect: bool,
    resident: Option<Arc<resident::ResidentHeap>>,
}

struct Binding {
    kind: vk::DescriptorType,
    push: u32,
    direct: bool,
}

/// Owned indirect-array descriptor binding for mixed heap pipelines that declare
/// non-runtime fixed bindings (e.g. ABI v5 compute `STORAGE_IMAGE` slots).
pub struct DirectHeapBinding {
    heap: Arc<resident::ResidentHeap>,
    _cells: Vec<resident::ResidentCell>,
    tables: Vec<Buffer>,
    roots: Box<[u8]>,
}

impl DirectHeapBinding {
    pub fn resident_heap_identity(&self) -> usize {
        self.heap.identity()
    }

    /// # Safety
    /// `command` must be recording on this device for a compatible heap pipeline.
    /// Keep this binding alive until every consuming command buffer finishes.
    pub unsafe fn bind(
        &self,
        command: vk::CommandBuffer,
        bda_roots: &[u8; NATIVE_HEAP_BASE as usize],
        same_resident_heap: bool,
    ) {
        unsafe {
            self.heap.bind_heap(command, same_resident_heap);
            self.heap.push_data(command, 0, bda_roots);
            if !self.roots.is_empty() {
                self.heap.push_data(command, NATIVE_HEAP_BASE, &self.roots);
            }
        }
    }
}

impl Drop for DirectHeapBinding {
    fn drop(&mut self) {
        for buffer in self.tables.drain(..) {
            self.heap.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
        }
    }
}

impl RetainedDevice {
    /// Compile the SPIR-V's existing set-zero binding numbers onto the global
    /// `VK_EXT_descriptor_heap`. Runtime sampled/sampler arrays map directly via
    /// `Mapping::constant_offset`; non-runtime fixed bindings (e.g. compute
    /// storage images) map via `Mapping::indirect_array`.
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
        for &(_, users, _) in schema.values() {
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
            Some(self.resident_heap()?)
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
        let mut has_indirect = false;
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
            descriptor_geometry(props, kind)?;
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
            has_indirect |= !direct;
            let mut users = users.as_raw();
            while users != 0 {
                let stage = users.trailing_zeros();
                users &= users - 1;
                mappings[stage as usize].push(if direct {
                    let (origin, stride) =
                        resident::direct_map(props, kind == vk::DescriptorType::SAMPLER)?;
                    Mapping::constant_offset(binding, kind, origin, stride)?
                } else if resident.is_some() {
                    Mapping::indirect_array(binding, kind, push, props)?
                } else {
                    return Err(Error::Memory);
                });
            }
            bindings.insert(
                binding,
                Binding {
                    kind,
                    push,
                    direct,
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
            has_indirect,
            resident,
        })))
    }

    /// Populate indirect-array index tables for fixed non-runtime bindings on a
    /// heap pipeline (e.g. compute storage images). Pure-direct plans do not
    /// need this; call `GraphicsHeapPlan::bind_direct` instead.
    pub fn direct_heap_binding(
        &self,
        plan: &GraphicsHeapPlan,
        rows: &[(u32, u32, &HeapDescriptor)],
    ) -> Result<DirectHeapBinding, Error> {
        if !Arc::ptr_eq(&self.owner, &plan.0.owner) || self.owner.faulted.load(Ordering::Acquire) {
            return Err(Error::Device);
        }
        let heap = plan.0.resident.as_ref().ok_or(Error::Phase)?.clone();
        let mut roots = vec![0u8; plan.0.push_slots * 8].into_boxed_slice();
        for slot in roots.chunks_exact_mut(8) {
            slot.copy_from_slice(&heap.empty_indices.to_ne_bytes());
        }
        let mut grouped: BTreeMap<u32, Vec<(u32, &HeapDescriptor)>> = BTreeMap::new();
        for &(binding, element, desc) in rows {
            let schema = plan.0.bindings.get(&binding).ok_or(Error::Missing)?;
            if schema.direct || schema.kind != desc.kind || desc.owner != self.owner.owner {
                return Err(Error::Pipeline);
            }
            grouped.entry(binding).or_default().push((element, desc));
        }
        let mut cells = Vec::with_capacity(rows.len());
        let mut tables = Vec::with_capacity(grouped.len());
        for (binding, mut entries) in grouped {
            entries.sort_unstable_by_key(|&(el, _)| el);
            if entries.windows(2).any(|w| w[0].0 == w[1].0) {
                return Err(Error::Pipeline);
            }
            let end = entries.last().unwrap().0.checked_add(1).ok_or(Error::Memory)?;
            let mut offsets = vec![0u32; end as usize];
            for (element, desc) in entries {
                let cell = heap.alloc_cell(desc)?;
                offsets[element as usize] = cell.offset;
                cells.push(cell);
            }
            let bytes_len = (offsets.len() as u64)
                .checked_mul(4)
                .ok_or(Error::Memory)?;
            let buf = self.owner.descriptor_heap_buffer(self.physical, bytes_len)?;
            let address = buf.device_address(self.device());
            if address == 0 || address % 4 != 0 {
                self.owner.recycle_buffer(Kind::DescriptorHeap, buf);
                return Err(Error::Memory);
            }
            let raw_bytes = unsafe {
                std::slice::from_raw_parts(offsets.as_ptr().cast::<u8>(), offsets.len() * 4)
            };
            if let Err(err) = buf.upload(0, raw_bytes) {
                self.owner.recycle_buffer(Kind::DescriptorHeap, buf);
                return Err(err);
            }
            let at = (plan.0.bindings[&binding].push - NATIVE_HEAP_BASE) as usize;
            roots[at..at + 8].copy_from_slice(&address.to_ne_bytes());
            tables.push(buf);
        }
        Ok(DirectHeapBinding {
            heap,
            _cells: cells,
            tables,
            roots,
        })
    }
}

impl GraphicsHeapPlan {
    pub fn uses_resident_heap(&self) -> bool {
        self.0.resident.is_some()
    }

    pub fn uses_stage_windows(&self) -> bool {
        self.0.stage_windows
    }

    pub fn has_indirect_bindings(&self) -> bool {
        self.0.has_indirect
    }

    pub fn resident_heap_identity(&self) -> Option<usize> {
        self.0.resident.as_ref().map(resident::ResidentHeap::identity)
    }

    /// Bind the global resident heap (if this plan uses any descriptors) and
    /// push the 64-byte stage BDA roots. Valid for any plan with
    /// `!has_indirect_bindings()` (all ABI v5 graphics and sampled-only compute).
    ///
    /// # Safety
    /// `command` must be recording on this device for a compatible heap pipeline.
    pub unsafe fn bind_direct(
        &self,
        command: vk::CommandBuffer,
        bda_roots: &[u8; NATIVE_HEAP_BASE as usize],
        same_resident_heap: bool,
    ) {
        if let Some(heap) = &self.0.resident {
            unsafe {
                heap.bind_heap(command, same_resident_heap);
                heap.push_data(command, 0, bda_roots);
            }
        } else {
            let heap = &self
                .0
                .owner
                .logical
                .native_graphics
                .as_ref()
                .expect("enabled heap for the plan lifetime")
                .heap;
            unsafe {
                heap.push_data(command, 0, bda_roots);
            }
        }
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
