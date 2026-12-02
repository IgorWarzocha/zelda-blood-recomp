//! Authored passes install the same keyed product used by a real guest draw.
use super::*;
use crate::graphics::guest_commands::{State, graphics::Graphics, state_objects::COLOR};

/// Exact first supported pass family; no retained live request or recipe IDs.
pub(in crate::graphics) struct AuthoredGraphics<'a> {
    pub mesh: &'a guest_shaders::GraphicsStartupProduct,
    pub fragment: &'a guest_shaders::GraphicsStartupProduct,
    pub target: shader_prep::authored::ColorTarget,
}

impl State {
    pub(in crate::graphics) fn prepare_authored_graphics(
        &mut self,
        priming: &mut nvn::GraphicsPriming,
        pass: AuthoredGraphics<'_>,
        verify: bool,
    ) -> Result<(), BootFault> {
        let caps = priming.caps().clone();
        let AuthoredGraphics {
            mesh,
            fragment,
            target,
        } = pass;
        let topology = vk::PrimitiveTopology::TRIANGLE_LIST;
        if fragment.artifact.stage != n::Stage::Fragment
            || mesh.artifact.stage != n::Stage::Mesh
            || fragment.spec.fragment_outputs != [n::Scalar::Uint]
            // The native fragment emitter declares only the channels in
            // this mask. Dynamic Vulkan A2C requires Location 0/Index 0
            // alpha (VUID 08919); the exact R-only export cannot enable it.
            || fragment.artifact.program.fragment_mask != 1
            || mesh_primitive(&mesh.artifact)? != topology
            || mesh.artifact.interface.writes_shading_rate
            || fragment.artifact.interface.writes_shading_rate
        {
            return Err(fault("unsupported authored mesh stages"));
        }
        let eds = caps.dynamic_state3;
        if target.samples != 1
            || target.logic_op != 3
            || target.blend_bits & 1 != 0
            || !eds.polygon_mode
            || !eds.depth_clamp_enable
            || !eds.sample_mask
            || !eds.depth_clip_negative_one_to_one
        {
            return Err(fault("unsupported authored mesh output state"));
        }
        let color = nvn::guest_layout::format_info(target.nvn_format)
            .map_err(fault)?
            .format;
        // Unrepresented draw operands remain dynamic on the selected device
        // and are irrelevant to the restricted scratch fragment output.
        let graphics = Graphics {
            color: Some((COLOR & !0xfff) | u32::from(target.logic_op) << 8),
            channel_mask: Some(target.channel_bits),
            // Sole legal host state, not a claim about the original NVN bit.
            alpha_to_coverage: Some(false),
            ..Graphics::default()
        };
        let samples = vk::SampleCountFlags::TYPE_1;
        let absent = vk::Format::UNDEFINED;
        let stage_products = [fragment, mesh];
        let mut layouts = Vec::new();
        for product in stage_products {
            product.qualify(&caps)?;
            layouts.extend(
                guest_shaders::stage_layout(product.artifact.stage, &product.spec)
                    .iter()
                    .copied(),
            );
        }
        let colors: Arc<[_]> = [color].into();
        let artifacts = [None, Some(&fragment.artifact), None, Some(&mesh.artifact)];
        let key = Key::new(
            artifacts.map(|artifact| artifact.map(Arc::as_ref)),
            BindingLayout::graphics_schema(&layouts, &caps),
            None,
            colors.clone(),
            Fixed::key(
                &graphics, topology, false, samples, absent, absent, false, &caps, true,
            ),
        );
        let raster = raster::values(
            &graphics,
            topology,
            topology,
            false,
            samples,
            &colors,
            fragment.artifact.program.fragment_mask,
            absent,
            absent,
            false,
            false,
        )?;
        let executable = Executable {
            artifacts,
            bindings: &[],
            attributes: &[],
            graphics: &graphics,
        };
        let fingerprints = stage_products.map(|product| product.artifact.fingerprint);
        if verify {
            eprintln!("nvn.authored_output phase=prime legal_a2c=false");
        }
        let output = key
            .prepare(&caps, executable, |recipe, stages| {
                priming
                    .install_mesh_output(recipe, stages, &fingerprints, &key.descriptors, raster)
                    .map_err(InstallError::Device)
            })
            .map_err(InstallError::boot)?;
        if verify {
            eprintln!("nvn.authored_output phase=verify legal_a2c=false");
            priming.verify_mesh_output(&output).map_err(fault)?;
            eprintln!(
                "nvn.authored_output phase=verified outputs={} legal_a2c=false invalid_a2c=true original_a2c=unresolved no_submit=true",
                priming.outputs_prepared()
            );
        }
        let pipeline = output.into_pipeline();
        self.render
            .pipelines
            .installed
            .get_mut()
            .unwrap()
            .entry(key)
            .or_insert_with(|| Installed {
                pipeline,
                prepared: AtomicBool::new(true),
            });
        Ok(())
    }
}
