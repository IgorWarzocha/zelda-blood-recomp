//! Graphics stages can be observed even when no whole executable recipe exists.
use super::{
    cold_startup,
    startup::{RETAINED_GRAPHICS, ShaderCaps, hex},
    startup_work::{drive_startup, startup_workers},
    *,
};
use nvn::Device;
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Instant};

pub(in crate::graphics) struct GraphicsStartupProduct {
    source: [u8; 32],
    spec: n::Specialization,
    artifact: Arc<n::Artifact>,
    hit: bool,
}

impl GraphicsStartupProduct {
    pub(in crate::graphics) fn qualify(&self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        graphics::qualify(&self.artifact, caps)
    }
}

pub(in crate::graphics) struct GraphicsStartupWorker {
    compiler: n::Compiler,
    root: Arc<PathBuf>,
    caps: ShaderCaps,
}

impl GraphicsStartupWorker {
    pub(in crate::graphics) fn fork(&self) -> Self {
        Self {
            compiler: self.compiler.fork_worker(),
            root: Arc::clone(&self.root),
            caps: self.caps,
        }
    }

    pub(in crate::graphics) fn prepare(
        &mut self,
        key: [u8; 32],
        cancel: &AtomicBool,
    ) -> Result<Option<GraphicsStartupProduct>, BootFault> {
        let request = n::GraphicsRequest::load(&self.root, key).map_err(fault)?;
        let source = request.load_source(&self.root).map_err(fault)?;
        let stage = source.info().map_err(fault)?.stage;
        if stage == n::Stage::Compute {
            return Err(fault("compute source in retained graphics request"));
        }
        let spec = self.caps.specialize(&source, request.specialization)?;
        if spec
            .images
            .iter()
            .any(|image| image.shape == n::ImageShape::Buffer)
        {
            return Ok(None);
        }
        let (hit, artifact) = cold_startup::product(
            &mut self.compiler,
            &self.root,
            cold_startup::Request::Graphics(key),
            self.caps,
            &source,
            &spec,
            cancel,
        )?;
        Ok(Some(GraphicsStartupProduct {
            source: source.identity(),
            spec,
            artifact,
            hit,
        }))
    }
}

impl State {
    pub(in crate::graphics) fn fork_graphics_startup(
        &self,
        root: &Path,
        caps: &nvn::GpuCaps,
    ) -> GraphicsStartupWorker {
        GraphicsStartupWorker {
            compiler: self.compilation.compiler.fork_worker(),
            root: Arc::new(root.to_path_buf()),
            caps: caps.into(),
        }
    }

    /// Only products already qualified for this device reach publication.
    pub(in crate::graphics) fn publish_graphics_startup(
        &mut self,
        request: [u8; 32],
        result: Option<GraphicsStartupProduct>,
    ) -> Option<(Arc<n::Artifact>, Arc<[nvn::BindingLayout]>)> {
        self.compilation.startup_graphics_checked.insert(request);
        let prepared = result?;
        let layout = stage_layout(prepared.artifact.stage, &prepared.spec);
        self.compilation.install_startup(
            prepared.source,
            prepared.spec,
            Arc::clone(&prepared.artifact),
        );
        Some((prepared.artifact, layout))
    }

    pub(in crate::graphics) fn prepare_graphics_inventory(
        &mut self,
        device: &mut Device,
        root: &Path,
        mut progress: impl FnMut(&mut Device, usize, usize) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let started = Instant::now();
        let keys = n::GraphicsRequest::inventory(root).map_err(fault)?;
        let observed = keys.len();
        let checked = std::mem::take(&mut self.compilation.startup_graphics_checked);
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|key| !checked.contains(key))
            .collect();
        let total = keys.len();
        let template = self.fork_graphics_startup(root, device.caps());
        let compiler = device.pipeline_compiler();
        let (mut cached, mut compiled, mut unsupported, mut failed) = (0, 0, 0, 0);
        let mut done = 0;
        progress(device, 0, total)?;
        drive_startup(
            &keys,
            || template.fork(),
            |worker, &key, cancel| {
                let product = worker.prepare(key, cancel)?;
                if let Some(product) = &product {
                    product.qualify(compiler.caps())?;
                }
                Ok(product)
            },
            |result: Option<(_, Result<_, BootFault>)>| {
                if let Some((index, result)) = result {
                    done += 1;
                    match result {
                        Ok(Some(prepared)) => {
                            cached += usize::from(prepared.hit);
                            compiled += usize::from(!prepared.hit);
                            // A stage-only observation cannot evict a stage
                            // known to be used by a whole graphics recipe.
                            if self.compilation.startup_graphics.len() < RETAINED_GRAPHICS {
                                self.compilation.install_startup(
                                    prepared.source,
                                    prepared.spec,
                                    prepared.artifact,
                                );
                            }
                        }
                        Ok(None) => unsupported += 1,
                        Err(error) => {
                            failed += 1;
                            if failed == 1 {
                                eprintln!(
                                    "native.startup graphics stage declined key={}: {error}",
                                    hex(keys[index])
                                );
                            }
                        }
                    }
                }
                progress(device, done, total)
            },
        )?;
        eprintln!(
            "native.startup graphics stages observed={observed} evaluated_by_recipes={} workers={} cache_hits={cached} compiled={compiled} unsupported={unsupported} failed={failed} elapsed_ms={}",
            observed - total,
            startup_workers(total),
            started.elapsed().as_millis()
        );
        Ok(())
    }
}
