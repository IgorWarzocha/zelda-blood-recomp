//! Ordered draw capture retains CPU inputs and recipe owners before native jobs.
use super::*;

pub(in crate::graphics::guest_commands) struct Captured {
    pub(super) next: Draw,
    pub(super) mesh: bool,
    pub(super) topology: vk::PrimitiveTopology,
    pub(super) attachments: Arc<Attachments>,
    pub(super) area: vk::Rect2D,
    pub(super) extent: [u32; 2],
    pub(super) inputs: Arc<InputLayout>,
    pub(super) args: DrawArgs,
    pub(super) index: Option<(nvn::PhysicalSlice, vk::IndexType)>,
    pub(super) mesh_words: Option<nvn::PhysicalSlice>,
    pub(in crate::graphics::guest_commands) stages: pipelines::StageSet<guest_shaders::Captured>,
}

impl Cache {
    pub(in crate::graphics::guest_commands) fn capture(
        &mut self,
        next: Draw,
        graphics: &Graphics,
        register: &Registers,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        records: &nvn::RecordingPool,
        mut plans: Option<&mut guest_shaders::Plans>,
    ) -> Result<Option<Captured>, BootFault> {
        if next.empty() || graphics.render_enable == Some(false) {
            return Ok(None);
        }
        let mesh = next.topology.is_none();
        let topology = next
            .topology
            .unwrap_or(vk::PrimitiveTopology::TRIANGLE_LIST);
        if !mesh
            && register.stages[2..5]
                .iter()
                .any(|stage| stage.source.is_some())
        {
            return Err(fault(
                "geometry/tessellation stage interface is not qualified for native NVN",
            ));
        }
        let targets = graphics
            .targets
            .as_ref()
            .ok_or_else(|| fault("NVN draw has no attachments in its resolved queue state"))?;
        let attachments = Attachments::get(device, targets)?;
        let area = attachments.area(graphics, device.caps())?;
        let extent = [area.extent.width, area.extent.height];
        let input_key = InterfaceKey {
            attributes: if mesh {
                [0; 16]
            } else {
                graphics.attributes.unwrap_or_default()
            },
            streams: if mesh {
                [[0; 2]; 16]
            } else {
                graphics
                    .streams
                    .unwrap_or_default()
                    .map(|stream| [stream.stride, stream.divisor])
            },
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
                    nvn::VertexInput::new(device.caps(), &vertices.bindings, &vertices.attributes)
                        .map_err(fault)?,
                ))
            } else {
                None
            };
            let inputs = Arc::new(InputLayout {
                vertices,
                interface: Arc::new(interface),
                fetch,
                vertex_input,
                colors: attachments.formats.as_ref().into(),
            });
            self.interfaces.insert(input_key.clone(), inputs.clone());
            inputs
        };
        let mut mesh_words = None;
        let (args, index) = arguments::physical_args(device, next.command, &mut mesh_words)?;
        let mut stages: pipelines::StageSet<guest_shaders::Captured> = Default::default();
        for input in stages::inputs(next, graphics, register, shaders) {
            let input = input?;
            let request = &input.request;
            let packet = shaders.capture_planned_packet(
                device,
                resources,
                StageRequest {
                    source: &request.source,
                    bindings: &request.bindings,
                    launch: request.launch,
                    graphics: Some(&inputs.interface),
                    textures: register.patch.texture_pool.as_ref(),
                    samplers: register.patch.sampler_pool.as_ref(),
                    words: RootWords {
                        flags: (graphics.color.unwrap_or(COLOR) >> 12) & 15,
                        alpha_reference: graphics.alpha_ref.unwrap_or_default().to_bits(),
                        first_mesh_group: input.first_mesh_group,
                    },
                },
                records,
                plans.as_deref_mut(),
            )?;
            stages[input.output] = Some(packet);
        }
        Ok(Some(Captured {
            next,
            mesh,
            topology,
            attachments,
            area,
            extent,
            inputs,
            args,
            index,
            mesh_words,
            stages,
        }))
    }
}
