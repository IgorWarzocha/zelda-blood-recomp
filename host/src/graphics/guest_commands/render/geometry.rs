//! Capture draw operands while retaining the immutable vertex declaration.
use super::*;

pub(super) struct Geometry {
    pub next: Draw,
    pub topology: vk::PrimitiveTopology,
    pub attachments: Arc<Attachments>,
    pub area: vk::Rect2D,
    pub extent: [u32; 2],
    pub inputs: Arc<InputLayout>,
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
        &mut self,
        next: Draw,
        graphics: &dyn GraphicsRead,
        device: &mut Device,
        retained: Option<&Arc<InputLayout>>,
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
        let attributes = if mesh {
            [0; 16]
        } else {
            graphics.attributes().unwrap_or_default()
        };
        let streams = if mesh {
            [[0; 2]; 16]
        } else {
            graphics
                .streams()
                .unwrap_or_default()
                .map(|stream| [stream.stride, stream.divisor])
        };
        let inputs = if let Some(inputs) = retained.filter(|input| {
            input.attributes == attributes
                && input.streams == streams
                && input.colors.as_ref() == attachments.formats.as_ref()
        }) {
            inputs.clone()
        } else {
            let input_key = InterfaceKey {
                attributes,
                streams,
                formats: attachments.formats.clone(),
            };
            let inputs = if let Some(inputs) = self.interfaces.get(&input_key) {
                inputs.clone()
            } else {
                let mut interface = GraphicsInterface::default();
                interface.color_formats(attachments.formats.iter().copied());
                let vertices = if mesh {
                    Vertices::default()
                } else {
                    Vertices::new(graphics, &mut interface)?
                };
                let fetch = Arc::new(pipelines::Fetch::new(
                    &vertices.bindings,
                    &vertices.attributes,
                ));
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
                let inputs = Arc::new(InputLayout {
                    attributes: input_key.attributes,
                    streams: input_key.streams,
                    vertices,
                    interface: Arc::new(interface),
                    fetch,
                    vertex_input,
                    colors: attachments.formats.as_ref().into(),
                });
                self.interfaces.insert(input_key.clone(), inputs.clone());
                inputs
            };
            inputs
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
