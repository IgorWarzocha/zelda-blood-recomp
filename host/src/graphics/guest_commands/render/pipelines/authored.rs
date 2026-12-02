//! Authored passes install the same keyed product used by a real guest draw.
use super::*;
use crate::graphics::guest_commands::{
    State, graphics::Graphics, state_objects::COLOR, vertices::vertex_format,
};
use shader_prep::authored::{ColorTarget, IndexedFetch};

/// Exact shading-rate pass family; no retained live request or recipe IDs.
pub(in crate::graphics) enum AuthoredInput<'a> {
    Mesh(&'a guest_shaders::GraphicsStartupProduct),
    Indexed(&'a guest_shaders::GraphicsStartupProduct, IndexedFetch),
}

pub(in crate::graphics) struct AuthoredGraphics<'a> {
    pub input: AuthoredInput<'a>,
    pub fragment: &'a guest_shaders::GraphicsStartupProduct,
    pub target: ColorTarget,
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
            input,
            fragment,
            target,
        } = pass;
        let mesh = matches!(input, AuthoredInput::Mesh(_));
        let mut bindings = Vec::new();
        let mut attributes = Vec::new();
        let (topology, geometry, artifacts) = match input {
            AuthoredInput::Mesh(product) => {
                if product.artifact.stage != n::Stage::Mesh {
                    return Err(fault("authored mesh stage mismatch"));
                }
                (
                    mesh_primitive(&product.artifact)?,
                    product,
                    [
                        None,
                        Some(&fragment.artifact),
                        None,
                        Some(&product.artifact),
                    ],
                )
            }
            AuthoredInput::Indexed(product, fetch) => {
                if product.artifact.stage != n::Stage::Vertex
                    || !caps.canonical_vertex_inputs()
                    || raster::index(u64::from(fetch.index_type))?.0 != vk::IndexType::UINT8_EXT
                    || product.artifact.interface.inputs.iter().any(|io| {
                        io.location >= fetch.formats.len() as u32 || io.scalar != n::Scalar::Float
                    })
                {
                    return Err(fault("unsupported authored indexed stage"));
                }
                bindings.push(vk::VertexInputBindingDescription::default().stride(fetch.stride));
                for (location, (format, offset)) in
                    fetch.formats.into_iter().zip(fetch.offsets).enumerate()
                {
                    attributes.push(
                        vk::VertexInputAttributeDescription::default()
                            .location(location as u32)
                            .format(vertex_format(format)?)
                            .offset(offset),
                    );
                }
                (
                    raster::topology(u64::from(fetch.primitive))?,
                    product,
                    [
                        Some(&product.artifact),
                        Some(&fragment.artifact),
                        None,
                        None,
                    ],
                )
            }
        };
        if fragment.artifact.stage != n::Stage::Fragment
            || fragment.spec.fragment_outputs != [n::Scalar::Uint]
            // The native fragment emitter declares only the channels in
            // this mask. Dynamic Vulkan A2C requires Location 0/Index 0
            // alpha (VUID 08919); the exact R-only export cannot enable it.
            || fragment.artifact.program.fragment_mask != 1
            || topology != vk::PrimitiveTopology::TRIANGLE_LIST
            || geometry.artifact.interface.writes_shading_rate
            || fragment.artifact.interface.writes_shading_rate
        {
            return Err(fault("unsupported authored shading-rate stages"));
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
            return Err(fault("unsupported authored shading-rate output state"));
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
        let stage_products = if mesh {
            [fragment, geometry]
        } else {
            [geometry, fragment]
        };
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
        let key = Key::new(
            artifacts.map(|artifact| artifact.map(Arc::as_ref)),
            BindingLayout::graphics_schema(&layouts, &caps),
            None,
            colors.clone(),
            Fixed::key(
                &graphics, topology, false, samples, absent, absent, false, &caps, mesh,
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
            !mesh && fragment.artifact.interface.inputs.iter().any(|io| io.flat),
            false,
        )?;
        let executable = Executable {
            artifacts,
            bindings: &bindings,
            attributes: &attributes,
            graphics: &graphics,
        };
        let fingerprints = stage_products.map(|product| product.artifact.fingerprint);
        if verify {
            eprintln!("nvn.authored_output phase=prime mesh={mesh} legal_a2c=false");
        }
        let output = key
            .prepare(&caps, executable, |recipe, stages| {
                priming
                    .install_output(recipe, stages, &fingerprints, &key.descriptors, raster)
                    .map_err(InstallError::Device)
            })
            .map_err(InstallError::boot)?;
        if verify {
            eprintln!("nvn.authored_output phase=verify mesh={mesh} legal_a2c=false");
            priming.verify_output(&output).map_err(fault)?;
            eprintln!(
                "nvn.authored_output phase=verified mesh={mesh} outputs={} legal_a2c=false invalid_a2c=true original_a2c=unresolved no_submit=true",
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
