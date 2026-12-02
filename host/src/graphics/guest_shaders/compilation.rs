//! Ordered demand/installation is separate from the exact compiler flight.
use super::{
    artifact_flights::{Demand, Flight},
    *,
};
use std::{
    sync::OnceLock,
    task::{Context, Poll},
};

type ProductLink = (Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>);

impl State {
    pub(in crate::graphics) fn start_shader_lead(&mut self, root: &Path, caps: &nvn::GpuCaps) {
        if std::thread::available_parallelism().map_or(1, usize::from) < 3 {
            return;
        }
        let compilation = self.compilation.get_mut().unwrap();
        // Preview and ordered demand share the canonical compiler cohort.
        // The nomination lane only discovers requests and checks warm stores.
        if compilation.workers.is_none() {
            match artifact_flights::Workers::start(
                &compilation.compiler,
                Arc::clone(&compilation.cancelled),
            ) {
                Ok(workers) => compilation.workers = Some(workers),
                Err(error) => {
                    eprintln!("native.shader_lead workers declined: {error}");
                    return;
                }
            }
        }
        let Some(predictions) = compilation.workers.as_ref().unwrap().predictions() else {
            return;
        };
        match prediction::Worker::start(
            root.to_path_buf(),
            caps,
            compilation.compiler.fork_worker(),
            Arc::clone(&compilation.flights),
            predictions,
            Arc::clone(&compilation.cancelled),
        ) {
            Ok(Some(lead)) => {
                self.shader_lead = lead.nomination();
                compilation.lead = Some(lead);
            }
            Ok(None) => {}
            Err(error) => eprintln!("native.shader_lead declined: {error}"),
        }
    }
}

#[derive(Clone)]
pub(super) enum Selection {
    Ready(ProductLink),
    Pending(Arc<Pending>),
}

pub(super) struct Pending {
    request: Arc<n::ExecutableRequest>,
    observed_graphics: Option<[u8; 32]>,
    flight: Arc<Flight>,
    demand: Option<Demand>,
    product: OnceLock<Result<ProductLink, BootFault>>,
    installed: OnceLock<()>,
}

impl Pending {
    pub fn executable_key(&self) -> [u8; 32] {
        self.request.identity()
    }

    pub fn ready(&self) -> bool {
        self.flight.get().is_some()
    }

    pub fn subscribe_capture(&self, waker: &std::task::Waker) -> bool {
        self.flight.subscribe_capture(waker)
    }

    pub fn require(&self) {
        if let Some(demand) = &self.demand {
            self.flight.require(demand, self.executable_key());
        }
    }

    pub fn poll(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.require();
        self.flight.poll(cx)
    }

    pub fn wait_blocking(&self) {
        self.require();
        let _ = self.flight.wait();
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
                    self.observed_graphics,
                );
                Ok((compiled.artifact, link, Some(compiled.receipt)))
            })
            .clone()
    }

    pub fn install(
        &self,
        compilation: &std::sync::Mutex<Compilation>,
        touch_epoch: &std::sync::atomic::AtomicU64,
    ) {
        let Some(Ok((artifact, link, receipt))) = self.product.get() else {
            return;
        };
        self.installed.get_or_init(|| {
            let mut compilation = compilation.lock().unwrap();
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
            touch_epoch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
    }
}

impl Compilation {
    // Compatibility callers with no resumable stage path consume the exact
    // same product, without holding a procedure, material or flight lock.
    pub fn request(
        &mut self,
        source: &Arc<n::Source>,
        specialization: n::Specialization,
    ) -> Result<Selection, BootFault> {
        if self.cancelled.stopped() {
            return Err(fault("native shader compilation cancelled"));
        }
        if let Some(hit) = self.cached(source, &specialization)? {
            return Ok(Selection::Ready(hit));
        }
        let identity = source.identity();
        let stage = source.info().map_err(fault)?.stage;
        let request =
            Arc::new(n::ExecutableRequest::new(source.clone(), specialization).map_err(fault)?);
        self.compiler.remember(source).map_err(fault)?;
        let compute = if stage == n::Stage::Compute
            && let Some(root) = self.compiler.source_directory()
        {
            Some(
                shader::compute_requests::record(root, identity, request.specialization())
                    .map_err(fault)?,
            )
        } else {
            None
        };
        let (flight, producer) = self.flights.claim(&request);
        let observe = producer.is_some() || flight.predicted();
        let graphics = if observe && stage != n::Stage::Compute {
            self.compiler
                .remember_live_request(source, request.specialization())
                .map_err(fault)?
        } else {
            None
        };
        if observe {
            if graphics.is_some() || compute.is_some() {
                let key = startup::hex(request.identity());
                let source = startup::hex(identity);
                if let Some(graphics) = graphics {
                    eprintln!(
                        "native.live_request key={key} source={source} graphics={}",
                        startup::hex(graphics)
                    );
                } else if let Some(compute) = compute {
                    eprintln!(
                        "native.live_request key={key} source={source} compute={compute:016x}.compute"
                    );
                }
            }
        }
        if let Some(producer) = producer {
            if self.workers.is_none() {
                self.workers = Some(artifact_flights::Workers::start(
                    &self.compiler,
                    self.cancelled.clone(),
                )?);
            }
            self.workers
                .as_ref()
                .unwrap()
                .submit(request.clone(), producer);
        }
        Ok(Selection::Pending(Arc::new(Pending {
            request,
            observed_graphics: graphics,
            flight,
            demand: self.workers.as_ref().map(artifact_flights::Workers::demand),
            product: OnceLock::new(),
            installed: OnceLock::new(),
        })))
    }
}
