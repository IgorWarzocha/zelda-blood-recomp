//! Device-qualified executables. No queue cursor, guest mappings or Vulkan recording loan.
use super::*;
use crate::native::replay::{graphics, world_preparation};
use std::path::Path;

pub(in crate::native::replay) struct Programs {
    pub(in crate::native::replay) compiler: shader::native::Compiler,
    pub(in crate::native::replay) cold: world_preparation::LiveCompiler,
    pub(in crate::native::replay) pipelines: pipeline::Pipelines,
    pub(in crate::native::replay) products: metadata::Products,
    pub(in crate::native::replay) compute: recipes::Recipes,
    pub(in crate::native::replay) graphics: graphics::NativeRecipes,
    pub(in crate::native::replay) fault_source: Option<[u8; 32]>,
}

impl Programs {
    pub(in crate::native::replay) fn open(
        cache: &Path,
        gpu: &vk::GameRenderer,
    ) -> Result<Self, Error> {
        let native_fault_source = storage_fault::capture_source_from_env()?;
        let source_root = cache.join("native-source");
        let mut native_compiler = shader::native::Compiler::default();
        native_compiler.set_directory(&source_root);
        let mut native_compute_recipes = recipes::Recipes::open(&source_root)?;
        native_compute_recipes
            .prepare_sampled_capacities(gpu.native_sampled_capacity_limit(false))?;
        Ok(Self {
            compiler: native_compiler,
            cold: Default::default(),
            pipelines: Default::default(),
            products: Default::default(),
            compute: native_compute_recipes,
            graphics: Default::default(),
            fault_source: native_fault_source,
        })
    }

    pub(super) fn install(
        &mut self,
        source: &n::Source,
        analysis: &Arc<n::Analysis>,
        specialization: n::Specialization,
        lookup: n::Specialization,
        image_plan: &Arc<images::Plan>,
        caps: vk::NativeCapabilities,
        anticipated: bool,
        pending_request: Option<&mut Option<[u8; 32]>>,
        cancellation: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Arc<metadata::Product>, Error> {
        let identity = source.identity();
        let compiler = &mut self.compiler;
        let cold_compiler = &mut self.cold;
        let product = self.products.get(
            identity,
            analysis,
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
                    cancellation,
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
        self.products
            .remember_live(identity, lookup, image_plan, &product);
        Ok(product)
    }
}
