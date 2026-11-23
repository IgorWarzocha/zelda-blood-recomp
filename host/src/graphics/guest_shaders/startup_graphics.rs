//! Graphics stages can be observed even when no whole executable recipe exists.
use super::{
    cold_startup,
    startup::{RETAINED_GRAPHICS, ShaderCaps},
    *,
};
mod sources;

use nvn::Device;
use std::{path::PathBuf, sync::atomic::AtomicBool};

pub(in crate::graphics) struct GraphicsStartupProduct {
    pub(super) source: [u8; 32],
    pub(super) spec: n::Specialization,
    pub(super) artifact: Arc<n::Artifact>,
    pub(super) hit: bool,
}

impl GraphicsStartupProduct {
    pub(in crate::graphics) fn qualify(&self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        graphics::qualify(&self.artifact, caps)
    }
}

pub(in crate::graphics) struct GraphicsStartupWorker {
    compiler: n::Compiler,
    sources: sources::Sources,
    root: Arc<PathBuf>,
    caps: ShaderCaps,
    background: bool,
    flights: Arc<artifact_flights::Flights>,
}

impl GraphicsStartupWorker {
    pub(in crate::graphics) fn fork(&self) -> Self {
        Self {
            compiler: self.compiler.fork_worker(),
            sources: sources::Sources::new(Arc::clone(&self.root)),
            root: Arc::clone(&self.root),
            caps: self.caps,
            background: self.background,
            flights: self.flights.clone(),
        }
    }

    fn background(mut self) -> Self {
        self.background = true;
        // Many exact material requests share one canonical executable. Keep
        // the checked product under the compiler's existing bounded policy.
        self.compiler.retain_prepared_products();
        self
    }

    pub(in crate::graphics) fn prepare(
        &mut self,
        key: [u8; 32],
        cancel: &AtomicBool,
    ) -> Result<Option<GraphicsStartupProduct>, BootFault> {
        let request = n::GraphicsRequest::load(&self.root, key).map_err(fault)?;
        let source = self.sources.load(&request).map_err(fault)?;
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
        let demand = n::ExecutableRequest::new(Arc::new(source), spec).map_err(fault)?;
        let (flight, producer) = self.flights.claim(&demand, !self.background);
        let (hit, artifact) = if let Some(producer) = producer {
            let product = cold_startup::requested_product(
                &mut self.compiler,
                &self.root,
                cold_startup::Request::Graphics(key),
                self.caps,
                &demand,
                cancel,
                !self.background,
            );
            match product {
                Ok((hit, built)) => {
                    let artifact = built.artifact.clone();
                    producer.publish(Ok(built));
                    (hit, artifact)
                }
                Err(cold_startup::Failure::Fault(error)) => {
                    producer.publish(Err(error.clone()));
                    return Err(error);
                }
                Err(cold_startup::Failure::Declined(error)) => {
                    let Err(producer) = producer.decline(error.clone()) else {
                        return Err(error);
                    };
                    // Optional admission couldn't run under the live owner's
                    // memory horizon. Keep its exact flight and use the normal
                    // required compiler path, without starting another job.
                    eprintln!(
                        "native shader exact demand escalated after optional decline: {error}"
                    );
                    let result = artifact_flights::compile(&mut self.compiler, &demand);
                    let artifact = result
                        .as_ref()
                        .map(|compiled| compiled.artifact.clone())
                        .map_err(Clone::clone);
                    producer.publish(result);
                    (false, artifact?)
                }
            }
        } else {
            (true, flight.wait()?.artifact)
        };
        Ok(Some(GraphicsStartupProduct {
            source: demand.source().identity(),
            spec: demand.specialization().clone(),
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
        let root = Arc::new(root.to_path_buf());
        GraphicsStartupWorker {
            compiler: self.compilation.compiler.fork_worker(),
            sources: sources::Sources::new(Arc::clone(&root)),
            root,
            caps: caps.into(),
            background: false,
            flights: self.compilation.flights.clone(),
        }
    }

    /// Only products already qualified for this device reach publication.
    pub(in crate::graphics) fn publish_graphics_startup(
        &mut self,
        request: [u8; 32],
        result: Option<GraphicsStartupProduct>,
    ) -> Option<(Arc<n::Artifact>, nvn::DescriptorLayout)> {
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

    pub(in crate::graphics) fn start_graphics_inventory(
        &mut self,
        device: &Device,
        root: &Path,
    ) -> Result<(), BootFault> {
        let keys = n::GraphicsRequest::inventory(root).map_err(fault)?;
        let observed = keys.len();
        let checked = std::mem::take(&mut self.compilation.startup_graphics_checked);
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|key| !checked.contains(key))
            .collect();
        let pending = keys.len();
        if pending != 0 {
            let worker = self.fork_graphics_startup(root, device.caps()).background();
            let capacity =
                RETAINED_GRAPHICS.saturating_sub(self.compilation.startup_graphics.len());
            self.compilation.startup_inventory = Some(startup_inventory::Inventory::start(
                keys,
                worker,
                device.caps().clone(),
                capacity,
            )?);
        }
        eprintln!(
            "native.startup graphics stages background observed={observed} evaluated_by_recipes={} pending={pending}; exact live demand takes priority",
            observed - pending,
        );
        Ok(())
    }
}
