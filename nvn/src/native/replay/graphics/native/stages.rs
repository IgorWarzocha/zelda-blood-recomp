//! All original stage artifacts must be ready before live resource uploads.
use super::*;

pub(super) fn native_scalar(scalar: shader::ScalarType) -> n::Scalar {
    match scalar {
        shader::ScalarType::Float => n::Scalar::Float,
        shader::ScalarType::Sint => n::Scalar::Sint,
        shader::ScalarType::Uint => n::Scalar::Uint,
    }
}

impl Executor {
    pub(super) fn native_graphics_products(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        draw: &Draw,
        sources: &[BoundSource],
        color_formats: &[v::Format],
        images: Vec<native_shader::StageImages>,
    ) -> Result<Vec<native_shader::StageProduct>, Error> {
        self.native_graphics_products_for(
            runtime,
            state,
            draw,
            sources,
            color_formats,
            false,
            Some(images),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_graphics_products_for(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        draw: &Draw,
        sources: &[BoundSource],
        color_formats: &[v::Format],
        anticipated: bool,
        images: Option<Vec<native_shader::StageImages>>,
    ) -> Result<Vec<native_shader::StageProduct>, Error> {
        if images
            .as_ref()
            .is_some_and(|images| images.len() != sources.len())
        {
            return Err(Error::Argument);
        }
        let mut images = images.map(Vec::into_iter);
        let mut specifications = Vec::with_capacity(sources.len());
        for bound in sources {
            let source = &bound.source;
            let info = source.info().map_err(|error| {
                Error::Unsupported(format!("native graphics source: {error:?}"))
            })?;
            let mut spec = n::Specialization::default();
            if info.stage == n::Stage::TessControl {
                spec.patch_vertices = state.patch_size;
            }
            if info.stage == n::Stage::TessEval {
                spec.patch_vertices = sources
                    .iter()
                    .filter_map(|bound| bound.source.info().ok())
                    .find(|info| info.stage == n::Stage::TessControl)
                    .map_or(state.patch_size, |info| info.max_output_vertices);
                return Err(Error::Unsupported(
                        "native tessellation evaluation requires SDK domain/spacing/output state; no inferred defaults".into(),
                    ));
            }
            if info.stage == n::Stage::Geometry {
                spec.geometry_input = Some(match draw.primitive {
                    0 => n::GeometryInput::Points,
                    1 | 3 => n::GeometryInput::Lines,
                    4..=6 => n::GeometryInput::Triangles,
                    10 | 11 => n::GeometryInput::LinesAdjacency,
                    12 | 13 => n::GeometryInput::TrianglesAdjacency,
                    primitive => {
                        return Err(Error::Unsupported(format!(
                            "native geometry input topology {primitive} requires actual preceding-stage output state"
                        )));
                    }
                });
            }
            if info.stage == n::Stage::Vertex {
                for (location, &attribute) in state.attributes.iter().enumerate() {
                    let scalar = if attribute & 255 == 0 {
                        n::Scalar::Float
                    } else {
                        native_scalar(vertex::format(attribute & 255)?.1)
                    };
                    for component in 0..4 {
                        spec.inputs.push(n::Io {
                            location: location as u32,
                            component,
                            scalar,
                            flat: false,
                            per_primitive: false,
                        });
                    }
                }
            }
            spec.fragment_outputs = color_formats
                .iter()
                .map(|&format| native_scalar(vertex::scalar(format)))
                .collect();
            specifications.push(spec);
        }
        // Admit every compiler product before any stage uploads live resources.
        // Carry the actual result into preparation instead of repeating source
        // persistence, capability specialization and the same product lookup.
        let mut products = Vec::with_capacity(sources.len());
        let mut pending_requests = Vec::new();
        let mut pending = None;
        let mut unavailable = None;
        for (index, (bound, spec)) in sources.iter().zip(specifications).enumerate() {
            let mut pending_request = None;
            let product = if anticipated {
                self.anticipate_native_shader_product(runtime, &bound.source, spec)
            } else if let Some(images) = &mut images {
                self.native_shader_product_with_images(
                    runtime,
                    &bound.source,
                    spec,
                    images.next().ok_or(Error::Argument)?,
                    &mut pending_request,
                )
            } else {
                self.native_shader_product(runtime, &bound.source, spec)
            };
            match product {
                Ok(product) => products.push(product),
                Err(error @ Error::NativeCompilationPending(_)) => {
                    // Independent immutable stage jobs share the existing cold
                    // session. Discover all of this draw's exact requests before
                    // parking it, rather than compiling vertex then fragment.
                    pending.get_or_insert(error);
                    pending_requests.push((index, pending_request));
                }
                Err(error) if anticipated => {
                    unavailable.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        if pending.is_some()
            && !anticipated
            && pending_requests
                .iter()
                .all(|(_, request)| request.is_some())
            && !sources
                .iter()
                .any(|bound| self.native_fault_source == Some(bound.source.identity()))
        {
            let mut ready = products.iter();
            let requests = (0..sources.len())
                .map(|index| {
                    pending_requests
                        .iter()
                        .find(|(stage, _)| *stage == index)
                        .and_then(|(_, request)| *request)
                        .or_else(|| {
                            ready.next().map(|stage| {
                                n::GraphicsRequest::key(
                                    stage.product.identity,
                                    &stage.product.specialization,
                                )
                            })
                        })
                        .ok_or(Error::Argument)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mesh = sources.iter().any(|bound| {
                bound
                    .source
                    .info()
                    .is_ok_and(|info| info.stage == n::Stage::Mesh)
            });
            self.retain_pending_graphics_recipe(
                runtime,
                state,
                draw,
                color_formats,
                requests,
                mesh,
            )?;
        }
        if let Some(error) = unavailable.or(pending) {
            return Err(error);
        }
        Ok(products)
    }

    pub(super) fn prepare_native_graphics_stages(
        &mut self,
        runtime: &Runtime,
        sources: &[BoundSource],
        products: Vec<native_shader::StageProduct>,
        attachments: &[crate::record::AttachedTexture],
        attachment_mapping: u64,
        private_driver: bool,
        companion: bool,
        transients: &mut Vec<u64>,
    ) -> Result<(Vec<Prepared>, Option<native_shader::ReadOnlyInputs>), Error> {
        if sources.len() != products.len() {
            return Err(Error::Argument);
        }
        let readonly = native_shader::ReadOnlyInputs::new(
            self,
            runtime,
            &products,
            attachments,
            Some(attachment_mapping),
        )?;
        let tape = if self.draw_bakes.eligible() && !private_driver && !companion {
            self.command_cursor
                .zip(readonly.as_ref())
                .and_then(|((_, _, cursor), readonly)| {
                    let group = runtime.queued_draw_group(cursor).ok().flatten()?;
                    self.stage_tape_scope(
                        runtime,
                        &products,
                        readonly,
                        group,
                        sources.iter().map(|bound| bound.serial),
                    )
                    .ok()
                    .flatten()
                })
        } else {
            None
        };
        if self.draw_bakes.eligible() {
            self.draw_bakes.observe(tape.is_some());
        }
        if let Some(((scope, spans), proof)) = tape.as_ref().zip(readonly.as_ref()) {
            if let Some(stages) = self.take_stage_bake(
                runtime,
                scope,
                spans,
                &products,
                proof,
                sources.iter().map(|bound| bound.serial),
                transients,
            )? {
                return Ok((stages, readonly));
            }
        } else {
            self.draw_bakes.cut();
        }
        let mut admission = std::mem::take(&mut self.native_input_admission);
        let result = (|| {
            let mut stages = Vec::with_capacity(sources.len());
            for (bound, product) in sources.iter().zip(products) {
                stages.push(self.prepare_native_shader_admitted(
                    runtime,
                    bound.serial,
                    &bound.source,
                    product,
                    None,
                    private_driver,
                    companion,
                    transients,
                    &mut admission,
                    readonly.as_ref(),
                    tape.is_some(),
                )?);
            }
            Ok(stages)
        })();
        self.native_input_admission = admission;
        result.map(|mut stages| {
            if let Some(((scope, spans), readonly)) = tape.zip(readonly.as_ref()) {
                // Qualification has no guest effects; an uncertain cache
                // receipt cannot turn a successful real preparation into a fault.
                let _ = self.remember_stage_bake(runtime, scope, &spans, readonly, &mut stages);
            }
            (stages, readonly)
        })
    }
}
