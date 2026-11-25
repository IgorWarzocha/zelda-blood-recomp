//! Device-generated ordered draw regions: retained layout, changed records, physical leases.
mod abi;
pub(crate) mod changes;
mod layout;
mod ordinals;
mod roots;
mod run;
pub(crate) mod storage;
mod tape;
use crate::Error;
use ash::vk;
pub(crate) use run::Run;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
pub(crate) use tape::TapeActions;

/// Original ABI field supplied directly to the generated argument stream.
#[derive(Clone, Copy)]
pub(crate) enum Field {
    Roots,
    Heap,
    Vertex,
    Index,
    Arguments,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum DrawKind {
    Direct,
    Indexed,
    Mesh,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Shape {
    pub stages: vk::ShaderStageFlags,
    pub push_bytes: u32,
    pub vertex_bindings: Vec<u32>,
    pub kind: DrawKind,
}
impl Shape {
    pub fn stride(&self) -> u32 {
        self.push_bytes
            + self.vertex_bindings.len() as u32 * 16
            + if self.kind == DrawKind::Indexed {
                16
            } else {
                0
            }
            + match self.kind {
                DrawKind::Direct => 16,
                DrawKind::Indexed => 20,
                DrawKind::Mesh => 12,
            }
    }
    fn supported(&self, device: &native_vk::graphics::RetainedDevice) -> bool {
        let Some(caps) = device.caps.generated_commands else {
            return false;
        };
        let tokens = self.vertex_bindings.len() + 2 + usize::from(self.kind == DrawKind::Indexed);
        device.caps.graphics_descriptor_heap
            && self.push_bytes >= 8
            && self.push_bytes % 4 == 0
            && caps.stages.contains(self.stages)
            && !self.stages.contains(vk::ShaderStageFlags::COMPUTE)
            && tokens <= caps.max_tokens as usize
            && self.stride() <= caps.max_stride
            && self.stride()
                - match self.kind {
                    DrawKind::Direct => 16,
                    DrawKind::Indexed => 20,
                    DrawKind::Mesh => 12,
                }
                <= caps.max_token_offset
            && (self.kind != DrawKind::Indexed || caps.vulkan_index_buffer)
            && (self.kind != DrawKind::Mesh
                || self.vertex_bindings.is_empty()
                    && self.stages.contains(vk::ShaderStageFlags::MESH_EXT))
            && self.vertex_bindings.iter().enumerate().all(|(i, binding)| {
                *binding < device.caps.limits.max_vertex_input_bindings
                    && !self.vertex_bindings[..i].contains(binding)
            })
    }
}
#[derive(Default)]
struct Cache {
    layouts: [HashMap<Shape, Arc<layout::Layout>>; 2],
    order: VecDeque<(Shape, bool)>,
}
#[derive(Default)]
struct Stats {
    layouts: AtomicU64,
    reused: AtomicU64,
    allocated: AtomicU64,
    evicted: AtomicU64,
    idle_bytes: AtomicU64,
    input_bytes: AtomicU64,
    written_bytes: AtomicU64,
    prepared: AtomicU64,
    recorded: AtomicU64,
    sequences: AtomicU64,
    declined: AtomicU64,
}
pub(crate) struct Engine {
    device: native_vk::graphics::RetainedDevice,
    api: abi::Api,
    cache: Mutex<Cache>,
    stats: Arc<Stats>,
}
impl Engine {
    pub fn load(device: &native_vk::graphics::RetainedDevice) -> Option<Self> {
        device.caps.generated_commands?;
        let Some(api) = abi::Api::load(device.instance(), device.device()) else {
            eprintln!(
                "nvn: generated commands enabled but entry points unavailable; retaining ordered draws"
            );
            return None;
        };
        Some(Self {
            device: device.clone(),
            api,
            cache: Default::default(),
            stats: Default::default(),
        })
    }
    fn layout(&self, shape: &Shape, explicit: bool) -> Result<Option<Arc<layout::Layout>>, Error> {
        let mut cache = self.cache.lock().unwrap();
        let mode = usize::from(explicit);
        if let Some(layout) = cache.layouts[mode].get(shape) {
            return Ok(Some(layout.clone()));
        }
        if !shape.supported(&self.device) {
            self.stats.declined.fetch_add(1, Relaxed);
            return Ok(None);
        }
        let layout = layout::Layout::new(&self.device, self.api, shape, explicit, &self.stats)?;
        while cache.order.len() >= 256 {
            if let Some((oldest, old_mode)) = cache.order.pop_front() {
                cache.layouts[usize::from(old_mode)].remove(&oldest);
            }
        }
        cache.order.push_back((shape.clone(), explicit));
        cache.layouts[mode].insert(shape.clone(), layout.clone());
        Ok(Some(layout))
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        let s = &self.stats;
        eprintln!(
            "nvn generated: layouts={} slots_new={} slots_reused={} slots_evicted={} idle_bytes={} prepared_regions={} recorded_regions={} recorded_sequences={} input_bytes={} written_bytes={} declined_layouts={}",
            s.layouts.load(Relaxed),
            s.allocated.load(Relaxed),
            s.reused.load(Relaxed),
            s.evicted.load(Relaxed),
            s.idle_bytes.load(Relaxed),
            s.prepared.load(Relaxed),
            s.recorded.load(Relaxed),
            s.sequences.load(Relaxed),
            s.input_bytes.load(Relaxed),
            s.written_bytes.load(Relaxed),
            s.declined.load(Relaxed)
        );
    }
}
