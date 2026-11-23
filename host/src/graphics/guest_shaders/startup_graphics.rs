//! Graphics stages can be observed even when no whole executable recipe exists.
use super::{cold_startup, startup::ShaderCaps, *};
mod sources;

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
    flights: Arc<artifact_flights::Flights>,
}

impl GraphicsStartupWorker {
    pub(in crate::graphics) fn fork(&self) -> Self {
        Self {
            compiler: self.compiler.fork_worker(),
            sources: sources::Sources::new(Arc::clone(&self.root)),
            root: Arc::clone(&self.root),
            caps: self.caps,
            flights: self.flights.clone(),
        }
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
        let (flight, producer) = self.flights.claim(&demand);
        let (hit, artifact) = if let Some(producer) = producer {
            let product = cold_startup::requested_product(
                &mut self.compiler,
                &self.root,
                cold_startup::Request::Graphics(key),
                self.caps,
                &demand,
                cancel,
            );
            match product {
                Ok((hit, built)) => {
                    let artifact = built.artifact.clone();
                    producer.publish(Ok(built));
                    (hit, artifact)
                }
                Err(error) => {
                    producer.publish(Err(error.clone()));
                    return Err(error);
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
            flights: self.compilation.flights.clone(),
        }
    }

    /// Only products already qualified for this device reach publication.
    pub(in crate::graphics) fn publish_graphics_startup(
        &mut self,
        result: Option<GraphicsStartupProduct>,
    ) -> Option<(Arc<n::Artifact>, nvn::DescriptorLayout)> {
        let prepared = result?;
        let layout = stage_layout(prepared.artifact.stage, &prepared.spec);
        self.compilation.install_startup(
            prepared.source,
            prepared.spec,
            Arc::clone(&prepared.artifact),
        );
        Some((prepared.artifact, layout))
    }
}
