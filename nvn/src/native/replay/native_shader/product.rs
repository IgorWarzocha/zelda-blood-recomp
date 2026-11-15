//! Resolve exact compiler products before allocating per-operation resources.
use super::*;
use crate::native::replay::world_preparation;

pub(in crate::native::replay) struct StageProduct {
    pub(in crate::native::replay) product: Arc<metadata::Product>,
    pub(super) image_plan: Arc<images::Plan>,
    pub(super) banks: Banks,
}

impl Executor {
    pub(in crate::native::replay) fn native_shader_product(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        specialization: n::Specialization,
    ) -> Result<StageProduct, Error> {
        self.native_shader_product_with_plan(runtime, source, specialization, None, false)
    }

    pub(in crate::native::replay) fn anticipate_native_shader_product(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        specialization: n::Specialization,
    ) -> Result<StageProduct, Error> {
        self.native_shader_product_with_plan(runtime, source, specialization, None, true)
    }

    pub(super) fn refresh_native_shader_product(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        mut prepared: StageProduct,
    ) -> Result<StageProduct, Error> {
        if prepared.product.identity != source.identity() {
            return Err(Error::Argument);
        }
        // Reuse only the compiler product. Queued handles, descriptor counters,
        // mapping/deletion stamps and null slots pass the ordinary live lookup.
        let plan = self.native_image_plan(
            runtime,
            source,
            &prepared.product.source_plan.analysis,
            &mut prepared.banks,
        )?;
        if !Arc::ptr_eq(&plan, &prepared.image_plan)
            && (plan.specializations != prepared.product.specialization.images
                || plan.samplers != prepared.product.specialization.samplers
                || plan.declarations != prepared.product.declarations)
        {
            return self.native_shader_product_with_plan(
                runtime,
                source,
                prepared.product.specialization.clone(),
                Some((plan, prepared.banks)),
                false,
            );
        }
        prepared.image_plan = plan;
        Ok(prepared)
    }

    fn native_shader_product_with_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        mut specialization: n::Specialization,
        prepared: Option<(Arc<images::Plan>, Banks)>,
        anticipated: bool,
    ) -> Result<StageProduct, Error> {
        let identity = source.identity();
        self.native_compiler.remember(source).map_err(|error| {
            Error::Unsupported(format!("native original source persistence: {error}"))
                .context(format!("original native source={identity:02x?}"))
        })?;
        let source_error = |error| {
            compiler_error(error).context(format!("original native source={identity:02x?}"))
        };
        let analysis = if anticipated {
            source.analysis()
        } else {
            source.prepared_analysis()
        }
        .map_err(source_error)?;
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
        specialization.dynamic_texture_offsets = caps.dynamic_texture_offsets;
        if !caps.buffer_device_address || !caps.shader_stages.contains(flags(info.stage)) {
            return Err(Error::Unsupported(format!(
                "native Ampere device capability missing for {:?}",
                info.stage
            )));
        }
        specialization.subgroup_size = if caps.subgroup32_stages.contains(flags(info.stage)) {
            32
        } else {
            caps.subgroup_size
        };
        specialization.cooperative_matrix = caps.cooperative_matrix;
        specialization.preserved_float16 = caps.preserved_float16;
        specialization.denorm_flush_32 = caps.denorm_flush_32;
        specialization.fault_capture = self.native_fault_source == Some(identity);
        if specialization.fault_capture {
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
        let (image_plan, banks) = if let Some(prepared) = prepared {
            prepared
        } else {
            let mut banks = Banks::new(info);
            let plan =
                self.native_image_plan_for(runtime, source, &analysis, &mut banks, !anticipated)?;
            (plan, banks)
        };
        specialization.images = image_plan.specializations.clone();
        specialization.samplers = image_plan.samplers.clone();
        if !anticipated
            && !self.native_products.contains_live_request(
                identity,
                &specialization,
                &image_plan.declarations,
            )
        {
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
                        Err(Error::NativeCompilationPending(ready))
                    }
                })
            },
        )?;
        if !anticipated {
            product
                .request_recorded
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(StageProduct {
            product,
            image_plan,
            banks,
        })
    }
}
