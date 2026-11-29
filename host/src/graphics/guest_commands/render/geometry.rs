//! Capture draw operands while retaining the immutable vertex declaration.
use super::*;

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
        let key = VertexKey {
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
        };
        let inputs = if let Some(inputs) = retained.filter(|input| input.key == key) {
            inputs.clone()
        } else if let Some(inputs) = self.vertex_layouts.read().unwrap().get(&key).cloned() {
            inputs
        } else {
            let built = Arc::new(VertexLayout::new(key, device)?);
            use std::collections::hash_map::Entry;
            match self.vertex_layouts.write().unwrap().entry(key) {
                Entry::Occupied(row) => row.get().clone(),
                Entry::Vacant(row) => row.insert(built).clone(),
            }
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
