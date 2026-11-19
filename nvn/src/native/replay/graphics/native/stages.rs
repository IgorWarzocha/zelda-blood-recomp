//! All original stage artifacts must be ready before live resource uploads.
use super::*;
use crate::native::DeviceSession;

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
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        sources: &sources::SourceSet,
        color_formats: &[v::Format],
        images: Vec<native_shader::StageImages>,
    ) -> Result<Vec<native_shader::StageProduct>, Error> {
        if images.len() != sources.len() {
            return Err(Error::Argument);
        }
        let key = assembly::Geometry::new(state, draw, sources, color_formats);
        let geometry = if let Some(geometry) = self.programs.graphics.assembly.geometry.get(&key) {
            self.programs.graphics.assembly.elided_geometry += sources.len() as u64;
            geometry
        } else {
            let geometry: Arc<[_]> = specifications(state, draw, sources, color_formats)?
                .into_iter()
                .zip(sources.iter())
                .map(|((stage, spec), bound)| {
                    self.qualify_native_geometry(&bound.source, stage, spec)
                })
                .collect();
            self.programs
                .graphics
                .assembly
                .geometry
                .insert(key, geometry.clone());
            geometry
        };
        let mut stages = geometry.iter().zip(images);
        self.collect_native_graphics_products(
            runtime,
            state,
            draw,
            sources,
            color_formats,
            false,
            |executor, source, pending| {
                let (spec, images) = stages.next().ok_or(Error::Argument)?;
                let key = (std::ptr::from_ref(spec) as usize, images.layout_id());
                let existing = executor.programs.graphics.assembly.stage_links.get(&key);
                if let Some(link) = &existing
                    && images.linkable(link)
                {
                    executor.programs.graphics.assembly.linked_stages += 1;
                    return Ok(images.bind(link));
                }
                let product = executor
                    .native_shader_product_with_images(runtime, source, spec, images, pending)?;
                if existing.is_none()
                    && let Some(link) = product.link(geometry.clone(), key.1)
                {
                    executor
                        .programs
                        .graphics
                        .assembly
                        .stage_links
                        .insert(key, link);
                }
                Ok(product)
            },
        )
    }

    pub(super) fn anticipate_native_graphics_products(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        sources: &[BoundSource],
        color_formats: &[v::Format],
    ) -> Result<Vec<native_shader::StageProduct>, Error> {
        let mut specs = specifications(state, draw, sources, color_formats)?.into_iter();
        self.collect_native_graphics_products(
            runtime,
            state,
            draw,
            sources,
            color_formats,
            true,
            |executor, source, _| {
                let (_, spec) = specs.next().ok_or(Error::Argument)?;
                executor.anticipate_native_shader_product(runtime, source, spec)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_native_graphics_products(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        draw: &Draw,
        sources: &[BoundSource],
        color_formats: &[v::Format],
        anticipated: bool,
        mut request: impl FnMut(
            &mut Self,
            &n::Source,
            &mut Option<[u8; 32]>,
        ) -> Result<native_shader::StageProduct, Error>,
    ) -> Result<Vec<native_shader::StageProduct>, Error> {
        // Admit every compiler product before any stage uploads live resources.
        let mut products = Vec::with_capacity(sources.len());
        let mut pending_requests = Vec::new();
        let mut pending = None;
        let mut unavailable = None;
        for (index, bound) in sources.iter().enumerate() {
            let mut pending_request = None;
            let product = request(self, &bound.source, &mut pending_request);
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
                .any(|bound| self.programs.fault_source == Some(bound.source.identity()))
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
        runtime: &DeviceSession,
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
                )?);
            }
            Ok(stages)
        })();
        self.native_input_admission = admission;
        result.map(|stages| (stages, readonly))
    }
}

fn specifications(
    state: &Snapshot,
    draw: &Draw,
    sources: &[BoundSource],
    formats: &[v::Format],
) -> Result<Vec<(n::Stage, n::Specialization)>, Error> {
    sources.iter().map(|bound| {
        let stage = bound.source.info().map_err(|error| {
            Error::Unsupported(format!("native graphics source: {error:?}"))
        })?.stage;
        let mut spec = n::Specialization::default();
        match stage {
            n::Stage::TessControl => spec.patch_vertices = state.patch_size,
            n::Stage::TessEval => return Err(Error::Unsupported(
                "native tessellation evaluation requires SDK domain/spacing/output state; no inferred defaults".into(),
            )),
            n::Stage::Geometry => {
                spec.geometry_input = Some(match draw.primitive {
                    0 => n::GeometryInput::Points,
                    1 | 3 => n::GeometryInput::Lines,
                    4..=6 => n::GeometryInput::Triangles,
                    10 | 11 => n::GeometryInput::LinesAdjacency,
                    12 | 13 => n::GeometryInput::TrianglesAdjacency,
                    primitive => return Err(Error::Unsupported(format!(
                        "native geometry input topology {primitive} requires actual preceding-stage output state"
                    ))),
                })
            }
            n::Stage::Vertex => {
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
            _ => {}
        }
        spec.fragment_outputs = formats
            .iter()
            .map(|&format| native_scalar(vertex::scalar(format)))
            .collect();
        Ok((stage, spec))
    }).collect()
}
