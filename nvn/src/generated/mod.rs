//! Device-generated ordered draw regions: retained layout, changed records, physical leases.
mod abi;
pub(crate) mod changes {
    //! Publication evidence comes from actual field writes, without another row.
    use super::Field;

    pub(crate) const EVENT: &str = "nvn_tape_fragment_changes";

    #[derive(Default)]
    pub(crate) struct Changes([[u64; 6]; 2]);

    impl Changes {
        pub(super) fn row(&mut self, explicit: bool) {
            self.0[usize::from(explicit)][0] += 1;
        }

        pub(super) fn written(&mut self, explicit: bool, field: Field, bytes: usize) {
            self.0[usize::from(explicit)][field as usize + 1] += bytes as u64;
        }

        pub(crate) fn merge(&mut self, tape: &Self) {
            for (out, value) in self.0.iter_mut().flatten().zip(tape.0.iter().flatten()) {
                *out += value;
            }
        }

        pub(crate) fn report(&self, batch: u64, companion_draws: u64) {
            for (mode, &[rows, roots, heap, vertex, index, arguments]) in self.0.iter().enumerate()
            {
                if rows == 0 {
                    continue;
                }
                platform::frame_trace::event(
                    EVENT,
                    format_args!(
                        "batch={batch} mode={} rows={rows} companion_draws={companion_draws} root_bytes={roots} heap_bytes={heap} vertex_bytes={vertex} index_bytes={index} argument_bytes={arguments}",
                        ["implicit", "explicit"][mode],
                    ),
                );
            }
        }
    }
}
mod layout;
mod ordinals;
mod roots;
pub(crate) mod storage;
mod tape;
use crate::Error;
use ash::vk;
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
    Indirect,
    IndexedIndirect,
    MeshIndirect,
}
impl DrawKind {
    pub(crate) fn indexed(self) -> bool {
        matches!(self, Self::Indexed | Self::IndexedIndirect)
    }

    fn mesh(self) -> bool {
        matches!(self, Self::Mesh | Self::MeshIndirect)
    }

    pub(crate) fn indirect(self) -> bool {
        matches!(
            self,
            Self::Indirect | Self::IndexedIndirect | Self::MeshIndirect
        )
    }

    fn bytes(self) -> u32 {
        match self {
            Self::Indexed => 20,
            Self::Mesh => 12,
            _ => 16,
        }
    }

    fn token(self) -> i32 {
        match self {
            Self::Direct => 6,
            Self::Indexed => 5,
            Self::Mesh => 1_000_328_000,
            Self::Indirect => 8,
            Self::IndexedIndirect => 7,
            Self::MeshIndirect => 1_000_328_001,
        }
    }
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
            + u32::from(self.kind.indexed()) * 16
            + self.kind.bytes()
    }
    pub(crate) fn supported(&self, device: &native_vk::graphics::RetainedDevice) -> bool {
        let Some(caps) = device.caps.generated_commands else {
            return false;
        };
        let tokens = self.vertex_bindings.len() + 2 + usize::from(self.kind.indexed());
        device.caps.graphics_descriptor_heap
            && self.push_bytes >= 8
            && self.push_bytes % 4 == 0
            && caps.stages.contains(self.stages)
            && !self.stages.contains(vk::ShaderStageFlags::COMPUTE)
            && tokens <= caps.max_tokens as usize
            && self.stride() <= caps.max_stride
            && self.stride() - self.kind.bytes() <= caps.max_token_offset
            && (!self.kind.indexed() || caps.vulkan_index_buffer)
            && (!self.kind.indirect() || caps.multi_draw_indirect_count)
            && (!self.kind.mesh()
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
        if std::env::var_os("ZELDA_NVN_DGC").as_deref() != Some(std::ffi::OsStr::new("1")) {
            static LOGGED: std::sync::Once = std::sync::Once::new();
            LOGGED.call_once(|| {
                eprintln!(
                    "nvn.generated: DGC disabled by default on RADV (set ZELDA_NVN_DGC=1 to enable)"
                );
            });
            return None;
        }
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
            "nvn generated: layouts={} recorded_regions={} recorded_sequences={} declined_layouts={}",
            s.layouts.load(Relaxed),
            s.recorded.load(Relaxed),
            s.sequences.load(Relaxed),
            s.declined.load(Relaxed)
        );
    }
}
