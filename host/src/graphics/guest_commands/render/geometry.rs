//! Capture draw operands while retaining the immutable vertex declaration.
use super::*;
use std::hash::{Hash, Hasher};

const THREAD_VERTEX_SETS: usize = 64;
const THREAD_VERTEX_WAYS: usize = 2;
const THREAD_VERTEX_LEN: usize = THREAD_VERTEX_SETS * THREAD_VERTEX_WAYS;

struct ThreadVertexLayouts {
    entries: [Option<(u64, Arc<VertexLayout>)>; THREAD_VERTEX_LEN],
}

impl ThreadVertexLayouts {
    const fn new() -> Self {
        Self {
            entries: [const { None }; THREAD_VERTEX_LEN],
        }
    }
}

thread_local! {
    static THREAD_VERTEX_LAYOUTS: std::cell::RefCell<ThreadVertexLayouts> =
        const { std::cell::RefCell::new(ThreadVertexLayouts::new()) };
}

#[inline]
fn vertex_key_hash(key: &VertexKey) -> u64 {
    let mut h = platform::fast_hash::FastHasher::default();
    key.hash(&mut h);
    h.finish()
}

pub(super) fn thread_vertex_layout(key: &VertexKey) -> Option<Arc<VertexLayout>> {
    let hash = vertex_key_hash(key);
    let base = ((hash as usize) & (THREAD_VERTEX_SETS - 1)) * THREAD_VERTEX_WAYS;
    THREAD_VERTEX_LAYOUTS.with(|cell| {
        let mut cache = cell.borrow_mut();
        for way in 0..THREAD_VERTEX_WAYS {
            let idx = base + way;
            if let Some((h, layout)) = &cache.entries[idx]
                && *h == hash
                && layout.key == *key
            {
                let hit = layout.clone();
                if way != 0 {
                    cache.entries.swap(base, idx);
                }
                return Some(hit);
            }
        }
        None
    })
}

fn remember_thread_vertex_layout(layout: &Arc<VertexLayout>) {
    let hash = vertex_key_hash(&layout.key);
    let base = ((hash as usize) & (THREAD_VERTEX_SETS - 1)) * THREAD_VERTEX_WAYS;
    THREAD_VERTEX_LAYOUTS.with(|cell| {
        let mut cache = cell.borrow_mut();
        for way in 0..THREAD_VERTEX_WAYS {
            if let Some((h, existing)) = &cache.entries[base + way]
                && *h == hash
                && existing.key == layout.key
            {
                if way != 0 {
                    cache.entries.swap(base, base + way);
                }
                return;
            }
        }
        let old = cache.entries[base].replace((hash, layout.clone()));
        cache.entries[base + 1] = old;
    });
}

pub(super) struct Geometry {
    pub next: Draw,
    pub topology: vk::PrimitiveTopology,
    pub attachments: Arc<Attachments>,
    pub area: vk::Rect2D,
    pub extent: [u32; 2],
    pub inputs: Arc<VertexLayout>,
    pub args: DrawArgs,
    pub index: Option<(nvn::PhysicalSlice, vk::IndexType)>,
    pub mesh_words: Option<nvn::PhysicalSlice>,
}

pub(super) struct OriginOperands<'a> {
    pub texture: u64,
    pub camera: guest_shaders::Range,
    pub directory: Option<&'a crate::graphics::guest_memory::DescriptorPool>,
}

impl Cache {
    pub(super) fn vertex_key(mesh: bool, graphics: &dyn GraphicsRead) -> VertexKey {
        VertexKey {
            attributes: if mesh {
                [0; 16]
            } else {
                graphics.attributes().unwrap_or_default()
            },
            streams: if mesh {
                [Stream::default(); 16]
            } else {
                graphics.streams().unwrap_or_default()
            },
        }
    }

    pub(super) fn resolve_vertex_layout(
        &self,
        key: VertexKey,
        device: &Device,
    ) -> Result<Arc<VertexLayout>, BootFault> {
        if let Some(inputs) = self.vertex_layouts.read().unwrap().get(&key).cloned() {
            remember_thread_vertex_layout(&inputs);
            return Ok(inputs);
        }
        let built = Arc::new(VertexLayout::new(key, device)?);
        use std::collections::hash_map::Entry;
        let layout = match self.vertex_layouts.write().unwrap().entry(key) {
            Entry::Occupied(row) => row.get().clone(),
            Entry::Vacant(row) => row.insert(built).clone(),
        };
        remember_thread_vertex_layout(&layout);
        Ok(layout)
    }

    pub(super) fn geometry(
        &self,
        next: Draw,
        graphics: &dyn GraphicsRead,
        device: &mut Device,
        retained: Option<&Arc<VertexLayout>>,
    ) -> Result<Geometry, BootFault> {
        let mesh = next.topology.is_none();
        let topology = next
            .topology
            .unwrap_or(vk::PrimitiveTopology::TRIANGLE_LIST);
        let targets = graphics
            .targets()
            .ok_or_else(|| fault("NVN draw has no attachments in its resolved queue state"))?;
        let attachments = Attachments::get(device, targets)?;
        let area = attachments.area(graphics, device.caps())?;
        let extent = [area.extent.width, area.extent.height];
        let key = Self::vertex_key(mesh, graphics);
        let inputs = if let Some(inputs) = retained.filter(|input| input.key == key) {
            inputs.clone()
        } else if let Some(inputs) = thread_vertex_layout(&key) {
            inputs
        } else {
            self.resolve_vertex_layout(key, device)?
        };
        let mut mesh_words = None;
        let (args, index) = arguments::physical_args(device, next.command, &mut mesh_words)?;
        Ok(Geometry {
            next,
            topology,
            attachments,
            area,
            extent,
            inputs,
            args,
            index,
            mesh_words,
        })
    }
}

impl VertexLayout {
    fn new(key: VertexKey, device: &Device) -> Result<Self, BootFault> {
        let canonical = device.caps().canonical_vertex_inputs();
        let mut interface = GraphicsInterface {
            canonical_vertex_inputs: canonical,
            ..GraphicsInterface::default()
        };
        let vertices = Vertices::decode(key.attributes, key.streams, &mut interface)?;
        let interface = if canonical {
            GraphicsInterface::canonical_vertex()
        } else {
            Arc::new(interface)
        };
        // A mesh and a vertex draw with no attributes can share this
        // input key. Keep the declaration even if the first user is mesh.
        let vertex_input = if device.caps().dynamic_vertex_input {
            Some(Arc::new(
                nvn::VertexInput::with_divisors(
                    device,
                    &vertices.bindings,
                    &vertices.attributes,
                    &vertices.divisors,
                )
                .map_err(fault)?,
            ))
        } else {
            if vertices.divisors.iter().any(|&divisor| divisor != 1) {
                return Err(fault(
                    "NVN vertex divisors require enabled dynamic vertex input",
                ));
            }
            None
        };
        Ok(Self {
            key,
            vertices,
            interface,
            fetch: OnceLock::new(),
            vertex_input,
        })
    }
}
