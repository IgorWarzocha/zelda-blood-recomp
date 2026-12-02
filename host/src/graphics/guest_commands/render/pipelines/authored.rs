//! Authored passes install the same keyed product used by a real guest draw.
use super::*;
use crate::graphics::guest_commands::{
    State, graphics::Graphics, state_objects::COLOR, vertices::vertex_format,
};
use shader_prep::authored::{ColorTarget, IndexedFetch, MainStaticShadow};

/// Source-qualified attachment declarations; no executable or stage is keyed
/// by the material/pass name.
pub(in crate::graphics) enum AuthoredTarget<'a> {
    Color(ColorTarget),
    Depth(&'a MainStaticShadow),
}

impl State {
    /// Qualifies only the no-rate-attachment (KEEP) class, not draws with
    /// inherited MIN/MAX/REPLACE attachment state. The packed primitive
    /// palette itself is an invocation operand in every class.
    pub(in crate::graphics) fn prepare_authored_graphics(
        &mut self,
        priming: &mut nvn::GraphicsPriming,
        slots: [Option<&guest_shaders::GraphicsStartupProduct>; 4],
        fetch: Option<IndexedFetch>,
        target: AuthoredTarget<'_>,
        verify: bool,
    ) -> Result<(), BootFault> {
        let caps = priming.caps().clone();
        let expected = [
            n::Stage::Vertex,
            n::Stage::Fragment,
            n::Stage::Task,
            n::Stage::Mesh,
        ];
        let mut layouts = Vec::new();
        let mut fingerprints = Vec::new();
        for (product, expected) in slots.iter().zip(expected) {
            let Some(p) = product else { continue };
            if p.artifact.stage != expected {
                return Err(fault("unexpected authored graphics stage"));
            }
            // The stage scheduler already qualified this product on these caps.
            layouts.extend(
                guest_shaders::stage_layout(expected, &p.spec)
                    .iter()
                    .copied(),
            );
            fingerprints.push(p.artifact.fingerprint);
        }
        let eds = caps.dynamic_state3;
        if !eds.polygon_mode
            || !eds.depth_clamp_enable
            || !eds.sample_mask
            || !eds.depth_clip_negative_one_to_one
        {
            return Err(fault("graphics output requires dynamic raster state"));
        }
        let Some(fragment) = slots[1] else {
            return Err(fault("missing authored fragment stage"));
        };
        let fs = &fragment.artifact;
        let mut bindings = Vec::new();
        let mut attributes = Vec::new();
        let (mesh, topology) = match (slots[0], slots[2], slots[3], fetch) {
            (None, _, Some(p), None) => (true, mesh_primitive(&p.artifact)?),
            (Some(p), None, None, Some(fetch)) => {
                if !caps.canonical_vertex_inputs()
                    || raster::index(u64::from(fetch.index_type))?.0 != vk::IndexType::UINT8_EXT
                    || p.artifact.interface.inputs.iter().any(|io| {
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
                (false, raster::topology(u64::from(fetch.primitive))?)
            }
            _ => return Err(fault("incompatible authored stages or fetch")),
        };
        if topology != vk::PrimitiveTopology::TRIANGLE_LIST {
            return Err(fault("unsupported authored primitive"));
        }
        let absent = vk::Format::UNDEFINED;
        let samples = vk::SampleCountFlags::TYPE_1;
        let format = |nvn_format| {
            nvn::guest_layout::format_info(nvn_format)
                .map(|info| info.format)
                .map_err(fault)
        };
        let (graphics, colors, depth): (_, Arc<[_]>, _) = match target {
            AuthoredTarget::Color(target)
                if target.samples == 1
                    && target.logic_op == 3
                    && target.blend_bits & 1 == 0
                    && fragment.spec.fragment_outputs == [n::Scalar::Uint]
                    && fs.program.fragment_mask == 1 =>
            {
                // R-only export cannot legally enable A2C (VUID 08919).
                let graphics = Graphics {
                    color: Some((COLOR & !0xfff) | u32::from(target.logic_op) << 8),
                    channel_mask: Some(target.channel_bits),
                    alpha_to_coverage: Some(false),
                    ..Graphics::default()
                };
                (graphics, Arc::from([format(target.nvn_format)?]), absent)
            }
            AuthoredTarget::Depth(target)
                if target.samples() == 1
                    && fragment.spec.fragment_outputs.is_empty()
                    && eds.alpha_to_coverage_enable
                    && target.alpha_to_coverage(
                        fs.program.fragment_mask,
                        fs.program.fragment_depth,
                        fs.program.fragment_sample_mask,
                    ) == Some([false, true]) =>
            {
                (
                    Graphics::default(),
                    Arc::from([]),
                    format(target.nvn_format())?,
                )
            }
            _ => return Err(fault("unsupported authored fragment output class")),
        };
        let artifacts = slots.map(|p| p.map(|p| &p.artifact));
        let key = Key::new(
            artifacts.map(|artifact| artifact.map(Arc::as_ref)),
            BindingLayout::graphics_schema(&layouts, &caps),
            None,
            colors.clone(),
            Fixed::key(
                &graphics, topology, false, samples, depth, absent, false, &caps, mesh,
            ),
        );
        let raster = raster::values(
            &graphics,
            topology,
            topology,
            false,
            samples,
            &colors,
            fs.program.fragment_mask,
            depth,
            absent,
            !mesh && fs.interface.inputs.iter().any(|io| io.flat),
            false,
        )?;
        let executable = Executable {
            artifacts,
            bindings: &bindings,
            attributes: &attributes,
            graphics: &graphics,
        };
        if verify {
            eprintln!("nvn.authored_output phase=prime mesh={mesh} depth={depth:?}");
        }
        let output = key
            .prepare(&caps, executable, |recipe, stages| {
                priming
                    .install_output(recipe, stages, &fingerprints, &key.descriptors, raster)
                    .map_err(InstallError::Device)
            })
            .map_err(InstallError::boot)?;
        if verify {
            eprintln!("nvn.authored_output phase=verify mesh={mesh} depth={depth:?}");
            priming.verify_output(&output).map_err(fault)?;
            eprintln!(
                "nvn.authored_output phase=verified outputs={} rate_attachment=false no_submit=true",
                priming.outputs_prepared()
            );
        }
        self.retain_authored(key, output.into_pipeline());
        Ok(())
    }

    fn retain_authored(&mut self, key: Key, pipeline: Pipeline) {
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
    }
}
