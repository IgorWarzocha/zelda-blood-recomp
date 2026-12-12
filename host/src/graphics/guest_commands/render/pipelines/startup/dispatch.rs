//! Bounded stage dependency graph and single-owner executable publication.
use super::*;
use platform::memory::{CompilationWait, DriverAdmission, DriverAdmissionRequest, DriverKind};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
};

pub(super) struct Dispatcher<'a> {
    caps: &'a nvn::GpuCaps,
    send: &'a mpsc::Sender<Work>,
    paths: VecDeque<PathBuf>,
    parked: VecDeque<Box<Job>>,
    retry: bool,
    window: usize,
    inflight: usize,
    next: usize,
    waiting: HashMap<usize, Candidate>,
    stages: HashMap<Request, Stage>,
    idle: VecDeque<Request>,
    seen: HashSet<Key>,
    pub covered_requests: HashSet<Request>,
    trace: bool,
    pub totals: Totals,
}

#[derive(Default)]
pub(super) struct Totals {
    pub done: usize,
    pub installed: usize,
    pub driver_only: usize,
    pub duplicate: usize,
    pub incompatible: usize,
    pub missing: usize,
    pub errors: usize,
    pub retried: usize,
    pub pressure: usize,
}

struct Stage {
    users: usize,
    state: StageState,
}

enum StageState {
    Preparing(Vec<usize>),
    Ready(Result<Option<(Arc<n::Artifact>, Arc<[nvn::BindingLayout]>)>, String>),
}

struct Candidate {
    outstanding: usize,
    input: Input,
}

enum Input {
    Fresh(PathBuf, Box<record::Record>),
    Retry(Box<Job>),
}

impl Input {
    fn record(&self) -> &record::Record {
        match self {
            Self::Fresh(_, record) => record,
            Self::Retry(job) => &job.record,
        }
    }
}

impl<'a> Dispatcher<'a> {
    pub fn new(
        paths: impl IntoIterator<Item = PathBuf>,
        workers: usize,
        caps: &'a nvn::GpuCaps,
        send: &'a mpsc::Sender<Work>,
    ) -> Self {
        Self {
            caps,
            send,
            paths: paths.into_iter().collect(),
            parked: Default::default(),
            retry: false,
            window: workers * 4,
            inflight: 0,
            next: 0,
            waiting: Default::default(),
            stages: Default::default(),
            idle: Default::default(),
            seen: Default::default(),
            covered_requests: Default::default(),
            trace: std::env::var_os("ZELDA_FRAME_CAUSAL_TRACE").is_some(),
            totals: Default::default(),
        }
    }

    pub fn finished(&self) -> bool {
        self.inflight == 0 && self.paths.is_empty() && self.parked.is_empty()
    }

    pub fn fill(&mut self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        if self.paths.is_empty() && self.inflight == 0 && !self.retry {
            self.retry = true;
            self.totals.retried = self.parked.len();
        }
        while self.inflight < self.window {
            let input = if self.retry {
                let Some(job) = self.parked.pop_front() else {
                    break;
                };
                Input::Retry(job)
            } else {
                let Some(path) = self.paths.pop_front() else {
                    break;
                };
                match record::Record::read(&path, caps) {
                    Ok(Some(record)) => Input::Fresh(path, Box::new(record)),
                    Ok(None) => {
                        self.totals.incompatible += 1;
                        self.totals.done += 1;
                        continue;
                    }
                    Err(error) => {
                        self.count_error(InstallError::State(error))?;
                        self.totals.done += 1;
                        continue;
                    }
                }
            };
            self.queue(input)?;
        }
        Ok(())
    }

    fn queue(&mut self, input: Input) -> Result<(), BootFault> {
        let ticket = self.next;
        self.next += 1;
        self.inflight += 1;
        let mut outstanding = 0;
        for &key in &input.record().requests {
            let stage = match self.stages.entry(key) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    self.send.send(Work::Stage(key)).map_err(|_| stopped())?;
                    e.insert(Stage {
                        users: 0,
                        state: StageState::Preparing(Vec::new()),
                    })
                }
            };
            if stage.users == 0 && matches!(stage.state, StageState::Ready(_)) {
                self.idle.retain(|candidate| *candidate != key);
            }
            stage.users += 1;
            if let StageState::Preparing(tickets) = &mut stage.state {
                tickets.push(ticket);
                outstanding += 1;
            }
        }
        if outstanding == 0 {
            self.ready(input)?;
        } else {
            self.waiting
                .insert(ticket, Candidate { outstanding, input });
        }
        Ok(())
    }

    fn ready(&mut self, input: Input) -> Result<(), BootFault> {
        let mut artifacts: Artifacts = Default::default();
        let mut layouts: StageSet<Arc<[nvn::BindingLayout]>> = Default::default();
        let mut bad = None;
        let mut missing = false;
        let mut incompatible = false;
        for &key in &input.record().requests {
            let stage = self.stages.get_mut(&key).expect("queued stage must exist");
            let StageState::Ready(result) = &stage.state else {
                unreachable!("all stage dependencies are complete")
            };
            match result {
                Ok(Some((artifact, layout))) => {
                    let slot = match artifact.stage {
                        n::Stage::Vertex => Some(0),
                        n::Stage::Fragment => Some(1),
                        n::Stage::Task if input.record().mesh => Some(2),
                        n::Stage::Mesh if input.record().mesh => Some(3),
                        _ => None,
                    };
                    if let Some(slot) = slot.filter(|&i| artifacts[i].is_none()) {
                        artifacts[slot] = Some(artifact.clone());
                        layouts[slot] = Some(layout.clone());
                    } else {
                        incompatible = true;
                    }
                }
                Ok(None) => missing = true,
                Err(error) => bad = Some(error.clone()),
            }
            stage.users -= 1;
            if stage.users == 0 {
                self.idle.push_back(key);
            }
        }
        while self.idle.len() > RETAINED_STAGES {
            let key = self.idle.pop_front().unwrap();
            self.stages.remove(&key);
        }
        if let Some(bad) = bad {
            if bad.contains("graphics request ABI mismatch") {
                self.totals.incompatible += 1;
            } else {
                self.count_error(InstallError::State(fault(bad)))?;
            }
        } else if missing {
            self.totals.missing += 1;
        } else if incompatible
            || if input.record().mesh {
                artifacts[3].is_none() || artifacts[0].is_some()
            } else {
                artifacts[0].is_none()
            }
        {
            self.totals.incompatible += 1;
        } else {
            let refs = artifacts.each_ref().map(Option::as_deref);
            let job = match input {
                Input::Fresh(path, record) => {
                    let descriptors: Vec<_> = layouts
                        .iter()
                        .flatten()
                        .flat_map(|s| s.iter().copied())
                        .collect();
                    let key = Key::new(
                        refs,
                        BindingLayout::graphics_schema(&descriptors, self.caps),
                        (!self.caps.dynamic_vertex_input && refs[0].is_some())
                            .then(|| Arc::new(Fetch::new(&record.bindings, &record.attributes))),
                        record.colors.clone(),
                        record.fixed.clone(),
                    );
                    if !self.seen.insert(key.clone()) {
                        self.totals.duplicate += 1;
                        self.done();
                        return Ok(());
                    }
                    Box::new(Job {
                        path,
                        key,
                        record,
                        request: None,
                    })
                }
                Input::Retry(mut job) => {
                    if refs.map(|stage| stage.map(|a| a.fingerprint)) != job.key.stages {
                        self.count_error(InstallError::State(fault(
                            "parked graphics stage fingerprint changed",
                        )))?;
                        self.done();
                        return Ok(());
                    }
                    job.request
                        .as_mut()
                        .expect("parked request")
                        .set_required(true);
                    job
                }
            };
            self.send
                .send(Work::Driver { job, artifacts })
                .map_err(|_| stopped())?;
            return Ok(());
        }
        self.done();
        Ok(())
    }

    pub fn receive(
        &mut self,
        reply: Reply,
        shaders: &mut guest_shaders::State,
        cache: &mut Pipelines,
        residency: &mut residency::Residency,
        device: &Device,
    ) -> Result<(), BootFault> {
        match reply {
            Reply::Stage(key, product) => {
                let result = match product {
                    Ok(p) => Ok(shaders.publish_graphics_startup(p)),
                    Err(error) => Err(error.to_string()),
                };
                let stage = self.stages.get_mut(&key).expect("known dependency");
                let StageState::Preparing(tickets) =
                    std::mem::replace(&mut stage.state, StageState::Ready(result))
                else {
                    unreachable!("one producer per stage request");
                };
                for ticket in tickets {
                    let row = self
                        .waiting
                        .get_mut(&ticket)
                        .expect("live recipe dependency");
                    row.outstanding -= 1;
                    if row.outstanding == 0 {
                        let row = self.waiting.remove(&ticket).unwrap();
                        self.ready(row.input)?;
                    }
                }
            }
            Reply::Driver(job, result) => {
                let resident = matches!(result, Ok(Install::Created(_)))
                    && residency.retain(device, self.totals.installed);
                if self.trace {
                    let outcome = match &result {
                        Ok(Install::Created(_)) if resident => "resident",
                        Ok(Install::Created(_)) => "driver_only",
                        Ok(Install::Pressure(_)) => "pressure",
                        Err(_) => "error",
                    };
                    eprintln!(
                        "nvn.graphics_startup_pso key={:016x} record={} outcome={outcome} heap={}",
                        job.key.trace_id(),
                        job.path.file_name().unwrap_or_default().to_string_lossy(),
                        self.caps.graphics_descriptor_heap,
                    );
                }
                match result {
                    Ok(Install::Created(pipeline)) if resident => {
                        self.covered_requests
                            .extend(job.record.requests.iter().copied());
                        cache.insert(job.key, Arc::new(OnceCell::with_value(pipeline)));
                        self.totals.installed += 1;
                    }
                    Ok(Install::Created(_)) => {
                        self.covered_requests
                            .extend(job.record.requests.iter().copied());
                        self.totals.driver_only += 1;
                    }
                    Ok(Install::Pressure(_)) if !self.retry => self.parked.push_back(job),
                    Ok(Install::Pressure(wait)) => {
                        eprintln!(
                            "nvn: graphics PSO pressure-deferred record={} available_bytes={} required_bytes={}; ordinary live dependency retained",
                            job.path.file_name().unwrap_or_default().to_string_lossy(),
                            wait.available_bytes,
                            wait.required_bytes(),
                        );
                        self.totals.pressure += 1;
                    }
                    Err(e) => self.count_error(e)?,
                }
                self.done();
            }
        }
        Ok(())
    }

    fn done(&mut self) {
        self.inflight -= 1;
        if !self.retry {
            self.totals.done += 1;
        }
    }

    fn count_error(&mut self, e: InstallError) -> Result<(), BootFault> {
        match e {
            InstallError::Startup(e) => Err(e),
            e @ InstallError::Device(nvn::Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) => {
                Err(e.boot())
            }
            e => {
                self.totals.errors += 1;
                if self.totals.errors == 1 {
                    eprintln!("nvn: retained graphics recipe declined: {e:?}");
                }
                Ok(())
            }
        }
    }
}

fn stopped() -> BootFault {
    fault("native graphics preparation workers stopped")
}

pub(super) struct Job {
    path: PathBuf,
    key: Key,
    record: Box<record::Record>,
    request: Option<DriverAdmissionRequest>,
}

pub(super) enum Install {
    Created(Installed),
    Pressure(CompilationWait),
}

impl Job {
    pub(super) fn probe_fragment_part(
        &self,
        preparation: &nvn::Preparation,
        installed: &Installed,
        artifacts: super::super::StageSet<&Arc<n::Artifact>>,
    ) -> Result<(), InstallError> {
        let record = &self.record;
        let fs = artifacts[1].ok_or_else(|| {
            InstallError::State(fault("fragment part probe requires a fragment stage"))
        })?;
        let raster_topology = match artifacts[3] {
            Some(mesh) => mesh_primitive(mesh).map_err(InstallError::State)?,
            None => record.topology,
        };
        let provoking_last = artifacts[3].is_none() && fs.interface.inputs.iter().any(|i| i.flat);
        if record.samples != vk::SampleCountFlags::TYPE_1 || record.fixed.rate != Default::default()
        {
            return Err(InstallError::State(fault(
                "fragment part probe needs single-sample default-rate targets",
            )));
        }
        let raster = raster::values(
            &record.graphics,
            record.topology,
            raster_topology,
            record.restart,
            record.samples,
            &record.colors,
            fs.program.fragment_mask,
            record.fixed.depth,
            record.fixed.stencil,
            provoking_last,
            record.negative,
            vk::FragmentShadingRateCombinerOpKHR::KEEP,
        )
        .map_err(InstallError::State)?;
        let profile = nvn::FragmentOutputProfile {
            colors: &record.colors,
            depth: record.fixed.depth,
            stencil: record.fixed.stencil,
            samples: record.samples,
            raster,
            bindings: &record.bindings,
            attributes: &record.attributes,
        };
        for attempt in 1..=2 {
            eprintln!(
                "nvn.fragment_part_probe phase=begin attempt={attempt} recipe={}",
                self.path.display()
            );
            let start = Instant::now();
            // SAFETY: this is the original record used to install this pipeline.
            // The record has no shading-rate attachment and retains the actual
            // formats, vertex declaration and invocation raster operands.
            unsafe { preparation.prepare_fragment_output(&installed.pipeline, &profile) }
                .map_err(InstallError::Device)?;
            eprintln!(
                "nvn.fragment_part_probe phase=end attempt={attempt} us={} no_submit=true",
                start.elapsed().as_micros()
            );
        }
        Ok(())
    }

    pub fn install(
        &mut self,
        device: &PipelineCompiler,
        artifacts: super::super::StageSet<&Arc<n::Artifact>>,
        workers: usize,
        cancel: &AtomicBool,
        measurements: &Measurements,
    ) -> Result<Install, InstallError> {
        let executable = Executable {
            artifacts,
            bindings: &self.record.bindings,
            attributes: &self.record.attributes,
            graphics: &self.record.graphics,
        };
        if platform::replay_cache_only() {
            let (pipeline, mut job) = self.key.defer(device, executable)?;
            if std::env::var_os("ZELDA_RGP_EXECUTION_STAGES").is_some()
                && let Some(identity) = self.key.diagnostic(Some(self.record.identity))
            {
                pipeline.retain_graphics_identity(identity);
            }
            if !job.try_cached().map_err(InstallError::Device)? {
                return Err(InstallError::Device(
                    vk::Result::PIPELINE_COMPILE_REQUIRED.into(),
                ));
            }
            eprintln!(
                "nvn: offline graphics cache-only hit recipe={}",
                self.path.display()
            );
            return Ok(Install::Created(Installed {
                pipeline,
                prepared: AtomicBool::new(true),
            }));
        }
        let request = self.request.get_or_insert_with(|| {
            let words = artifacts.iter().flatten().map(|a| a.spirv.len()).sum();
            DriverAdmissionRequest::for_pipeline(words, DriverKind::Graphics, workers, true)
        });
        let mut permit = loop {
            match request
                .poll(cancel)
                .map_err(|e| InstallError::Startup(fault(e)))?
            {
                DriverAdmission::Granted(permit) => break permit,
                DriverAdmission::Waiting(wait) if wait.active != 0 || !wait.ordered => {
                    // A busy cohort or an older ticket is not a failed job.
                    // Keep the fair ticket until the owning permit changes.
                    request
                        .wait_for_change(cancel)
                        .map_err(|e| InstallError::Startup(fault(e)))?;
                }
                DriverAdmission::Waiting(wait) => {
                    // First in line, all credits returned, still cannot fit.
                    request.set_required(false);
                    return Ok(Install::Pressure(wait));
                }
            }
        };
        let _running = measurements.driver.enter();
        let pipeline = self
            .key
            .install(device, executable, true, self.record.identity)?;
        permit.driver_completed();
        Ok(Install::Created(pipeline))
    }
}
