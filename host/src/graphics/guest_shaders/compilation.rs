//! Ordered demand/installation is separate from the exact compiler flight.
use super::{artifact_flights::Flight, *};
use std::{
    sync::OnceLock,
    task::{Context, Poll},
};

type ProductLink = (Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>);

#[derive(Clone)]
pub(super) enum Selection {
    Ready(ProductLink),
    Pending(Arc<Pending>),
}

pub(super) struct Pending {
    request: Arc<n::ExecutableRequest>,
    flight: Arc<Flight>,
    product: OnceLock<Result<ProductLink, BootFault>>,
    installed: OnceLock<()>,
    _priority: Option<startup_inventory::Demand>,
}

impl Pending {
    pub fn flight_key(&self) -> usize {
        Arc::as_ptr(&self.flight) as usize
    }

    pub fn ready(&self) -> bool {
        self.flight.get().is_some()
    }

    pub fn poll(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.flight.poll(cx)
    }

    /// With a ready flight this performs only qualification and installation
    /// of the exact live stage layout. No guest resource enters the compiler.
    pub fn resolve(&self, caps: &nvn::GpuCaps) -> Result<ProductLink, BootFault> {
        self.product
            .get_or_init(|| {
                let compiled = self
                    .flight
                    .get()
                    .expect("ready exact executable flight")
                    .clone()?;
                graphics::qualify(&compiled.artifact, caps)?;
                let link = StageLink::with_selector(
                    self.request.source().identity(),
                    compiled.artifact.stage,
                    self.request.specialization(),
                    compiled.rate,
                );
                Ok((compiled.artifact, link, Some(compiled.receipt)))
            })
            .clone()
    }

    pub fn install(&self, compilation: &mut Compilation) {
        let Some(Ok((artifact, link, receipt))) = self.product.get() else {
            return;
        };
        self.installed.get_or_init(|| {
            let identity = self.request.source().identity();
            let specialization = self.request.specialization();
            let products = compilation.products.entry(identity).or_default();
            if !products.iter().any(|old| {
                old.specialization == *specialization
                    && old.artifact.as_ptr() == Arc::as_ptr(artifact)
            }) {
                products.push(Product {
                    specialization: specialization.clone(),
                    artifact: Arc::downgrade(artifact),
                    artifact_use: *receipt,
                    link: Some(link.clone()),
                    from_startup: false,
                });
            }
            if let Some(receipt) = receipt {
                compilation.compiler.touch_artifact(*receipt, artifact);
            }
        });
    }
}

impl Compilation {
    // Compatibility callers with no resumable stage path consume the exact
    // same product, without holding a procedure, material or flight lock.
    pub fn compile(
        &mut self,
        source: &Arc<n::Source>,
        specialization: &n::Specialization,
        device: &nvn::GpuCaps,
    ) -> Result<ProductLink, BootFault> {
        match self.request(source, specialization.clone())? {
            Selection::Ready(product) => Ok(product),
            Selection::Pending(pending) => {
                pending.flight.wait()?;
                let product = pending.resolve(device)?;
                pending.install(self);
                Ok(product)
            }
        }
    }

    pub fn request(
        &mut self,
        source: &Arc<n::Source>,
        specialization: n::Specialization,
    ) -> Result<Selection, BootFault> {
        if let Some(hit) = self.cached(source, &specialization)? {
            return Ok(Selection::Ready(hit));
        }
        let identity = source.identity();
        let stage = source.info().map_err(fault)?.stage;
        let priority = if let Some(inventory) = &self.startup_inventory {
            let key = (stage != n::Stage::Compute)
                .then(|| n::GraphicsRequest::key(identity, &specialization));
            let (priority, product) = inventory.demand(key)?;
            if let Some(product) = product {
                self.install_startup(product.source, product.spec, product.artifact);
                if let Some(hit) = self.cached(source, &specialization)? {
                    return Ok(Selection::Ready(hit));
                }
            }
            Some(priority)
        } else {
            None
        };
        let request =
            Arc::new(n::ExecutableRequest::new(source.clone(), specialization).map_err(fault)?);
        self.compiler.remember(source).map_err(fault)?;
        self.compiler
            .remember_live_request(source, request.specialization())
            .map_err(fault)?;
        if stage == n::Stage::Compute
            && let Some(root) = self.compiler.source_directory()
        {
            shader::compute_requests::record(root, identity, request.specialization())
                .map_err(fault)?;
        }
        let (flight, producer) = self.flights.claim(&request, true);
        if let Some(producer) = producer {
            if self.workers.is_none() {
                self.workers = Some(artifact_flights::Workers::start(&self.compiler)?);
            }
            self.workers
                .as_ref()
                .unwrap()
                .submit(request.clone(), producer);
        }
        Ok(Selection::Pending(Arc::new(Pending {
            request,
            flight,
            product: OnceLock::new(),
            installed: OnceLock::new(),
            _priority: priority,
        })))
    }
}
