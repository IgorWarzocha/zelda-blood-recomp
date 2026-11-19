//! Resolve exact compiler products before allocating per-operation resources.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::world_preparation;
use std::borrow::Cow;

/// Device-qualified geometry only. The live image shape never belongs here.
pub(in crate::native::replay) struct QualifiedSpecialization(n::Specialization);

enum Geometry<'a> {
    Base(n::Specialization),
    Qualified(&'a QualifiedSpecialization),
}

/// The early all-stage image owner lives only inside this graphics attempt.
pub(in crate::native::replay) struct StageImages {
    pub(super) source: [u8; 32],
    pub(super) image_plan: Arc<images::Plan>,
    pub(super) banks: Banks,
    pub(super) image_validation: Option<images::Validation>,
}

/// Installed executable for one exact geometry/image ABI. It owns neither
/// operation banks nor physical resources; those arrive with the new command.
pub(in crate::native::replay) struct LinkedStage {
    _geometry: Arc<[QualifiedSpecialization]>,
    _image: Arc<images::Plan>,
    product: Arc<metadata::Product>,
}

impl StageImages {
    pub(in crate::native::replay) fn layout_id(&self) -> usize {
        Arc::as_ptr(&self.image_plan) as usize
    }

    pub(in crate::native::replay) fn linkable(&self, link: &LinkedStage) -> bool {
        self.image_validation.is_some() || link.product.source_plan.analysis.images.is_empty()
    }

    pub(in crate::native::replay) fn bind(self, link: &LinkedStage) -> StageProduct {
        StageProduct {
            banks: self.banks,
            image_validation: self.image_validation,
            image_plan: self.image_plan,
            product: link.product.clone(),
        }
    }
}

impl StageProduct {
    pub(in crate::native::replay) fn link(
        &self,
        geometry: Arc<[QualifiedSpecialization]>,
        layout: usize,
    ) -> Option<Arc<LinkedStage>> {
        ((self.image_validation.is_some() || self.product.source_plan.analysis.images.is_empty())
            && Arc::as_ptr(&self.image_plan) as usize == layout)
            .then(|| {
                Arc::new(LinkedStage {
                    _geometry: geometry,
                    _image: self.image_plan.clone(),
                    product: self.product.clone(),
                })
            })
    }
}

enum ProductImages {
    Early(StageImages),
    Checked(Arc<images::Plan>, Banks, Option<images::Validation>),
}

pub(in crate::native::replay) struct StageProduct {
    pub(in crate::native::replay) product: Arc<metadata::Product>,
    pub(super) image_plan: Arc<images::Plan>,
    pub(super) banks: Banks,
    pub(super) image_validation: Option<images::Validation>,
}

impl Executor {
    pub(in crate::native::replay) fn qualify_native_geometry(
        &self,
        source: &n::Source,
        stage: n::Stage,
        mut specialization: n::Specialization,
    ) -> QualifiedSpecialization {
        qualify(
            &mut specialization,
            self.gpu.native_capabilities(),
            stage,
            self.native_fault_source == Some(source.identity()),
        );
        QualifiedSpecialization(specialization)
    }

    pub(in crate::native::replay) fn native_shader_product(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        specialization: n::Specialization,
    ) -> Result<StageProduct, Error> {
        self.native_shader_product_with_plan(
            runtime,
            source,
            Geometry::Base(specialization),
            None,
            false,
            None,
        )
    }

    pub(in crate::native::replay) fn native_shader_product_with_images(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        specialization: &QualifiedSpecialization,
        images: StageImages,
        pending_request: &mut Option<[u8; 32]>,
    ) -> Result<StageProduct, Error> {
        self.native_shader_product_with_plan(
            runtime,
            source,
            Geometry::Qualified(specialization),
            Some(ProductImages::Early(images)),
            false,
            Some(pending_request),
        )
    }

    pub(in crate::native::replay) fn anticipate_native_shader_product(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        specialization: n::Specialization,
    ) -> Result<StageProduct, Error> {
        self.native_shader_product_with_plan(
            runtime,
            source,
            Geometry::Base(specialization),
            None,
            true,
            None,
        )
    }

    pub(super) fn refresh_native_shader_product(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        mut prepared: StageProduct,
    ) -> Result<StageProduct, Error> {
        if prepared.product.identity != source.identity() {
            return Err(Error::Argument);
        }
        // Keep this attempt's immutable logical inputs, while counters, descriptor
        // dependencies, mapping/deletion stamps and null slots stay live.
        let (plan, validation) = if let Some(validation) = prepared.image_validation.take() {
            self.refresh_native_image_plan(
                runtime,
                source,
                &prepared.product.source_plan.analysis,
                &mut prepared.banks,
                &prepared.image_plan,
                validation,
            )?
        } else {
            (
                self.native_image_plan(
                    runtime,
                    source,
                    &prepared.product.source_plan.analysis,
                    &mut prepared.banks,
                )?,
                None,
            )
        };
        if !Arc::ptr_eq(&plan, &prepared.image_plan)
            && (plan.specializations() != prepared.product.specialization.images.as_slice()
                || plan.samplers() != prepared.product.specialization.samplers.as_slice()
                || plan.runtime_sampled_images
                    != prepared.product.specialization.runtime_sampled_images
                || plan.declarations != prepared.product.declarations)
        {
            return self.native_shader_product_with_plan(
                runtime,
                source,
                Geometry::Base(prepared.product.specialization.clone()),
                Some(ProductImages::Checked(plan, prepared.banks, validation)),
                false,
                None,
            );
        }
        prepared.image_plan = plan;
        prepared.image_validation = validation;
        Ok(prepared)
    }

    fn native_shader_product_with_plan(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
        geometry: Geometry<'_>,
        prepared: Option<ProductImages>,
        anticipated: bool,
        pending_request: Option<&mut Option<[u8; 32]>>,
    ) -> Result<StageProduct, Error> {
        let mut timing = super::super::phase_profile::Span::begin(
            "native-product-selection",
            "source-capabilities",
        );
        let identity = source.identity();
        self.native_compiler.remember(source).map_err(|error| {
            Error::Unsupported(format!("native original source persistence: {error}"))
                .context(format!("original native source={identity:02x?}"))
        })?;
        let source_error = |error| {
            compiler_error(error).context(format!("original native source={identity:02x?}"))
        };
        let analysis = source.analysis().map_err(source_error)?;
        if anticipated && !images::immutable_inputs(&analysis) {
            return Err(Error::Unsupported(
                "native lookahead needs guest handle inputs".into(),
            ));
        }
        let info = analysis.program;
        if info.driver.storage_buffers > 16 || info.driver.uniform_buffers > 16 {
            return Err(Error::Argument.context("native NVN2 buffer-table capacity"));
        }
        let caps = self.gpu.native_capabilities();
        if !caps.buffer_device_address || !caps.shader_stages.contains(flags(info.stage)) {
            return Err(Error::Unsupported(format!(
                "native Ampere device capability missing for {:?}",
                info.stage
            )));
        }
        let fault_capture = self.native_fault_source == Some(identity);
        let specialization = match geometry {
            Geometry::Base(mut specialization) => {
                qualify(&mut specialization, caps, info.stage, fault_capture);
                specialization.images.clear();
                specialization.samplers.clear();
                specialization.runtime_sampled_images = false;
                Cow::Owned(specialization)
            }
            Geometry::Qualified(geometry) => {
                debug_assert_eq!(geometry.0.fault_capture, fault_capture);
                Cow::Borrowed(&geometry.0)
            }
        };
        if fault_capture {
            if !matches!(info.stage, n::Stage::Compute | n::Stage::Fragment) {
                return Err(Error::Unsupported(
                    "selected native scalar capture requires a compute or fragment source".into(),
                ));
            }
            if info.stage == n::Stage::Fragment && !self.gpu.fragment_stores_and_atomics_supported()
            {
                return Err(Error::Unsupported(
                    "selected fragment scalar capture requires enabled fragmentStoresAndAtomics"
                        .into(),
                ));
            }
        }
        timing.advance("image-plan-validation");
        let (image_plan, banks, image_validation) = match prepared {
            Some(ProductImages::Checked(plan, banks, validation)) => (plan, banks, validation),
            Some(ProductImages::Early(mut images)) => {
                if images.source != identity {
                    return Err(Error::Argument);
                }
                // Preserve the original persistence/capability error ordering.
                // Fresh logical validation follows those checks, as before.
                let (plan, validation) = if let Some(validation) = images.image_validation {
                    self.refresh_native_image_plan(
                        runtime,
                        source,
                        &analysis,
                        &mut images.banks,
                        &images.image_plan,
                        validation,
                    )?
                } else {
                    (
                        self.native_image_plan(runtime, source, &analysis, &mut images.banks)?,
                        None,
                    )
                };
                (plan, images.banks, validation)
            }
            None => {
                let mut banks = Banks::new(info);
                if !anticipated && info.stage == n::Stage::Compute {
                    (banks.handle_inputs, banks.handle_recovery) =
                        images::HandleInputs::new(self, runtime, &[source], &[])?;
                }
                let plan = self.native_image_plan_for(
                    runtime,
                    source,
                    &analysis,
                    &mut banks,
                    !anticipated,
                )?;
                (plan, banks, None)
            }
        };
        timing.advance("ordinary-product-lookup");
        if let Some(product) =
            self.native_products
                .get_live(identity, &specialization, &image_plan, anticipated)
        {
            return Ok(StageProduct {
                product,
                image_plan,
                banks,
                image_validation,
            });
        }
        let lookup = specialization.into_owned();
        let mut specialization = lookup.clone();
        specialization.runtime_sampled_images = image_plan.runtime_sampled_images;
        specialization.images = image_plan.specializations().to_vec();
        specialization.samplers = image_plan.samplers().to_vec();
        if !anticipated
            && !self.native_products.contains_live_request(
                identity,
                &specialization,
                &image_plan.declarations,
            )
        {
            source.observe_analysis_use();
            // Every installed compute product passed this exact request boundary.
            // Warm hits need neither re-encoding nor hashing the retained recipe.
            if info.stage == n::Stage::Compute {
                self.native_compute_recipes
                    .record(identity, &specialization)?;
            }
            self.native_compiler
                .remember_live_request(source, &specialization)
                .map_err(|error| {
                    Error::Unsupported(format!("native request persistence: {error}"))
                        .context(format!("original native source={identity:02x?}"))
                })?;
            if world_preparation::live_compilation_is_local()
                && self
                    .native_compiler
                    .load_prepared(source, &specialization)
                    .map_err(|error| {
                        Error::Unsupported(format!("native prepared artifact: {error}"))
                            .context(format!("original native source={identity:02x?}"))
                    })?
                    .is_none()
            {
                self.reclaim_cold_headroom(
                    runtime,
                    platform::memory::CompilationPermit::cold_headroom(n::cold_source_bytes(
                        source,
                    )),
                )?;
            }
        }
        let compiler = &mut self.native_compiler;
        let cold_compiler = &mut self.native_cold_compiler;
        let product = self.native_products.get(
            identity,
            &analysis,
            specialization,
            image_plan.declarations.clone(),
            caps,
            |specialization| {
                let compile = if anticipated {
                    world_preparation::compile_anticipated
                } else {
                    world_preparation::compile_live
                };
                compile(
                    cold_compiler,
                    compiler,
                    source,
                    specialization,
                    runtime.compiler_cancellation(),
                )
                .map_err(|error| {
                    Error::Unsupported(format!("native Ampere compilation: {error}"))
                        .context(images::compile_failure_facts(specialization))
                        .context(format!("original native source={identity:02x?}"))
                })
                .and_then(|product| match product {
                    world_preparation::LiveProduct::Ready(artifact) => Ok(artifact),
                    world_preparation::LiveProduct::Pending(ready) => {
                        if let Some(request) = pending_request {
                            // The complete live request was persisted above.
                            // Hash only this cold dependency, never a warm draw.
                            *request = Some(n::GraphicsRequest::key(identity, specialization));
                        }
                        Err(Error::NativeCompilationPending(ready))
                    }
                })
            },
        )?;
        if !anticipated {
            if !product
                .request_recorded
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                // Startup or lookahead may have created this same executable
                // with an earlier live occupancy. Its representative key must
                // exist before a whole-draw recipe references the product.
                compiler
                    .remember_live_request(source, &product.specialization)
                    .map_err(|error| {
                        Error::Unsupported(format!(
                            "native representative request persistence: {error}"
                        ))
                    })?;
            }
            product
                .request_recorded
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.native_products
            .remember_live(identity, lookup, &image_plan, &product);
        Ok(StageProduct {
            product,
            image_plan,
            banks,
            image_validation,
        })
    }
}

fn qualify(
    specialization: &mut n::Specialization,
    caps: vk::NativeCapabilities,
    stage: n::Stage,
    fault_capture: bool,
) {
    specialization.dynamic_texture_offsets = caps.dynamic_texture_offsets;
    specialization.subgroup_size = if caps.subgroup32_stages.contains(flags(stage)) {
        32
    } else {
        caps.subgroup_size
    };
    specialization.cooperative_matrix = caps.cooperative_matrix;
    specialization.preserved_float16 = caps.preserved_float16;
    specialization.denorm_flush_32 = caps.denorm_flush_32;
    specialization.fault_capture = fault_capture;
}
