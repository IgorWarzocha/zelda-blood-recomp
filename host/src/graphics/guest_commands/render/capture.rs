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
        let mut driver = [0; 6];
        driver[0] = match next.command {
            Command::Direct { first_instance, .. } | Command::Indexed { first_instance, .. } => {
                first_instance
            }
            _ => 0,
        };
        let mut mesh_words = None;
        let (args, index) = arguments::physical_args(device, next.command, &mut mesh_words)?;
        let task = (mesh && graphics.geometry_mode == Some(1))
            .then(|| register.stages[6].source.as_ref())
            .flatten();
        let first = if let Command::Mesh { first, groups } = next.command {
            driver[2..5].copy_from_slice(&groups);
            first
        } else {
            0
        };
        let initial = if task.is_some() { 6 } else { 7 };
        let mut stages: pipelines::StageSet<guest_shaders::Captured> = Default::default();
        for (output, slot) in [(0, 0), (1, 1), (2, 6), (3, 7)] {
            if (slot == 0 && mesh) || (slot == 6 && task.is_none()) || (slot == 7 && !mesh) {
                continue;
            }
            let stage = &register.stages[slot];
            let Some(source) = &stage.source else {
                if slot == 0 || slot == 7 {
                    return Err(fault(("NVN draw missing required shader slot", slot)));
                }
                continue;
            };
            let paired;
            let source = if slot == 7 {
                paired = shaders.pair_mesh(source, task);
                &paired
            } else {
                source
            };
            driver[5] = if slot == initial { first } else { 0 };
            let launch = match &args {
                DrawArgs::Indirect { .. } => Launch::GraphicsIndirect(driver),
                DrawArgs::MeshIndirect { .. } => Launch::MeshIndirect {
                    first_in_driver: mesh_words.is_some() && slot == initial,
                    first_in_root: mesh_words.is_some() && slot >= 6,
                },
                _ => Launch::Graphics(driver),
            };
            let packet = shaders.capture_packet(
                device,
                resources,
                StageRequest {
                    source,
                    bindings: &stage.bindings,
                    launch,
                    graphics: Some(&inputs.interface),
                    textures: register.patch.texture_pool.as_ref(),
                    samplers: register.patch.sampler_pool.as_ref(),
                    words: RootWords {
                        flags: (graphics.color.unwrap_or(COLOR) >> 12) & 15,
                        alpha_reference: graphics.alpha_ref.unwrap_or_default().to_bits(),
                        first_mesh_group: if slot >= 6 { first } else { 0 },
                    },
                },
                records,
            )?;
            stages[output] = Some(packet);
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
