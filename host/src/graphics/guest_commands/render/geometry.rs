//! Capture draw operands while retaining the immutable vertex declaration.
use super::*;
use crate::graphics::guest_commands::draw_args::Command;
use crate::graphics::guest_shaders;
use nvn::DrawArgs;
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

pub(in crate::graphics::guest_commands) struct Geometry {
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

pub(in crate::graphics::guest_commands) struct OriginOperands<'a> {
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
        device: &nvn::Preparation,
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

    pub(in crate::graphics::guest_commands) fn geometry(
        &self,
        next: Draw,
        graphics: &dyn GraphicsRead,
        device: &nvn::Preparation,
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
        let (args, index) = physical_args(device, next.command, &mut mesh_words)?;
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

fn physical_args(
    device: &nvn::Preparation,
    command: Command,
    mesh_words: &mut Option<nvn::PhysicalSlice>,
) -> Result<(DrawArgs, Option<(nvn::PhysicalSlice, vk::IndexType)>), BootFault> {
    Ok(match command {
        Command::Direct {
            count,
            instances,
            first,
            first_instance,
        } => (
            DrawArgs::Direct(vk::DrawIndirectCommand {
                vertex_count: count,
                instance_count: instances,
                first_vertex: first,
                first_instance,
            }),
            None,
        ),
        Command::Indexed {
            index,
            count,
            instances,
            first_instance,
            vertex_offset,
        } => {
            let indices = device
                .binding(index.address, index.bytes * u64::from(count))
                .map_err(fault)?;
            (
                DrawArgs::Indexed(vk::DrawIndexedIndirectCommand {
                    index_count: count,
                    instance_count: instances,
                    first_index: 0,
                    vertex_offset,
                    first_instance,
                }),
                Some((indices, index.format)),
            )
        }
        Command::Indirect { arguments, index } => {
            let size = if index.is_some() { 20 } else { 16 };
            let source = device.binding(arguments, size).map_err(fault)?;
            let index = index
                .map(|index| {
                    device
                        .binding_tail(index.address)
                        .map(|span| (span, index.format))
                })
                .transpose()
                .map_err(fault)?;
            (
                DrawArgs::Indirect {
                    source,
                    indexed: index.is_some(),
                    count: 1,
                    stride: size as u32,
                },
                index,
            )
        }
        Command::Mesh { groups, .. } => (DrawArgs::Mesh { groups }, None),
        Command::MeshIndirect {
            arguments,
            one_dimensional: false,
        } => (
            DrawArgs::MeshIndirect {
                source: device.binding(arguments, 12).map_err(fault)?,
            },
            None,
        ),
        Command::MeshIndirect {
            arguments,
            one_dimensional: true,
        } => {
            *mesh_words = Some(device.binding(arguments, 8).map_err(fault)?);
            // The NVN 1D ABI is {count, first}. Vulkan instead reads
            // {x, y, z}; first is delivered through the stage inputs below.
            let dims = device
                .draw_operand_data(&[0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0])
                .map_err(fault)?;
            (DrawArgs::MeshIndirect { source: dims }, None)
        }
    })
}

pub(in crate::graphics::guest_commands) fn collect_indirect_patches(
    args: &DrawArgs,
    stages: &pipelines::StageSet<Arc<StagePacket>>,
    mesh_words: Option<&nvn::PhysicalSlice>,
) -> Result<smallvec::SmallVec<[(nvn::PhysicalSlice, nvn::PhysicalSlice, u64); 2]>, nvn::Error> {
    let mut patches = smallvec::SmallVec::new();
    let (source, len) = match args {
        DrawArgs::Indirect {
            source, indexed, ..
        } => (source.slice(if *indexed { 16 } else { 12 }, 4)?, 4),
        DrawArgs::MeshIndirect { source } => {
            if let Some(words) = mesh_words {
                patches.push((words.clone(), source.clone(), 4));
                let first = words.slice(4, 4)?;
                for stage in stages.iter().flatten() {
                    if let Some(root) = &stage.indirect_first_group {
                        patches.push((first.clone(), root.clone(), 4));
                    }
                }
                if let Some(bank) = stages[2]
                    .as_ref()
                    .or(stages[3].as_ref())
                    .filter(|initial| initial.driver_copy_words & 8 != 0)
                    .and_then(|initial| initial.indirect_driver.as_ref())
                {
                    patches.push((first, bank.slice(16, 4)?, 4));
                }
            }
            (source.clone(), 12)
        }
        _ => return Ok(patches),
    };
    for stage in stages.iter().flatten() {
        if let Some(input) = &stage.indirect_driver {
            if len == 12 {
                // In the mesh ABI only three dimension words are adjacent.
                // The optional first group at +16 was handled separately.
                let words = stage.driver_copy_words & 7;
                if words != 0 {
                    let first = u64::from(words.trailing_zeros());
                    let last = u64::from(u8::BITS - words.leading_zeros());
                    let bytes = (last - first) * 4;
                    patches.push((
                        source.slice(first * 4, bytes)?,
                        input.slice(first * 4, bytes)?,
                        bytes,
                    ));
                }
            } else {
                patches.push((source.clone(), input.clone(), len));
            }
        }
    }
    Ok(patches)
}

impl VertexLayout {
    fn new(key: VertexKey, device: &nvn::Preparation) -> Result<Self, BootFault> {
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
