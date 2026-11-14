//! Resolve exact compiler products before allocating per-operation resources.
use super::*;
use crate::native::replay::world_preparation;

pub(in crate::native::replay) struct StageProduct {
    pub(super) product: Arc<metadata::Product>,
    pub(super) image_plan: Arc<images::Plan>,
}

impl Executor {
    pub(in crate::native::replay) fn native_shader_product(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        mut specialization: n::Specialization,
    ) -> Result<StageProduct, Error> {
        let identity = source.identity();
        self.native_compiler.remember(source).map_err(|error| {
            Error::Unsupported(format!("native original source persistence: {error}"))
                .context(format!("original native source={identity:02x?}"))
        })?;
        let source_error = |error| {
            compiler_error(error).context(format!("original native source={identity:02x?}"))
        };
        let analysis = source.analysis().map_err(source_error)?;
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
        let image_plan = self.native_image_plan(runtime, source, &analysis)?;
        specialization.images = image_plan.specializations.clone();
        specialization.samplers = image_plan.samplers.clone();
        if !self
            .native_products
            .contains(identity, &specialization, &image_plan.declarations)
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
                world_preparation::compile_live(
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
        Ok(StageProduct {
            product,
            image_plan,
        })
    }
}
