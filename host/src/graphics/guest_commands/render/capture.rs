//! Ordered draw capture retains CPU inputs and recipe owners before native jobs.
use super::*;

pub(in crate::graphics::guest_commands) struct Captured {
    pub(super) geometry: Geometry,
    pub(in crate::graphics::guest_commands) stages: pipelines::StageSet<guest_shaders::Captured>,
}

impl Cache {
    pub(in crate::graphics::guest_commands) fn capture(
        &mut self,
        next: Draw,
        graphics: &dyn GraphicsRead,
        register: &Registers,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        records: &nvn::RecordingPool,
        mut plans: Option<&mut guest_shaders::Plans>,
    ) -> Result<Option<Captured>, BootFault> {
        if next.empty() || graphics.render_enable() == Some(false) {
            return Ok(None);
        }
        let mesh = next.topology.is_none();
        if !mesh
            && register.stages[2..5]
                .iter()
                .any(|stage| stage.source.is_some())
        {
            return Err(fault(
                "geometry/tessellation stage interface is not qualified for native NVN",
            ));
        }
        let geometry = self.geometry(next, graphics, device, None)?;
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
                    graphics: Some(&geometry.inputs.interface),
                    textures: register.patch.texture_pool.as_ref(),
                    samplers: register.patch.sampler_pool.as_ref(),
                    words: RootWords {
                        flags: (graphics.color().unwrap_or(COLOR) >> 12) & 15,
                        alpha_reference: graphics.alpha_ref().unwrap_or_default().to_bits(),
                        first_mesh_group: input.first_mesh_group,
                    },
                },
                records,
                plans.as_deref_mut(),
            )?;
            stages[input.output] = Some(packet);
        }
        Ok(Some(Captured { geometry, stages }))
    }
}
