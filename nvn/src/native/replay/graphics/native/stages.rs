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
        let mut pending = None;
        let mut unavailable = None;
        for (bound, spec) in sources.iter().zip(specifications) {
            let product = if anticipated {
                self.anticipate_native_shader_product(runtime, &bound.source, spec)
            } else if let Some(images) = &mut images {
                self.native_shader_product_with_images(
                    runtime,
                    &bound.source,
                    spec,
                    images.next().ok_or(Error::Argument)?,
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
                }
                Err(error) if anticipated => {
                    unavailable.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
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
                    transients,
                    &mut admission,
                    readonly.as_ref(),
                )?);
            }
            Ok(stages)
        })();
        self.native_input_admission = admission;
        result.map(|stages| (stages, readonly))
    }
}
