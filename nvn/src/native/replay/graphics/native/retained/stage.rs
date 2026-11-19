//! Bounded lookahead for the exact retained pass; publication stays with replay.
use super::*;
use std::{
    sync::{
        Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const RECORDS_AHEAD: usize = 32;
const MAX_WORKERS: usize = 12;
const REUSE_LIMIT: usize = 4096;
const POLL_INTERVAL: Duration = Duration::from_millis(16);

type RequestKey = [u8; 32];
pub(super) type Product = Arc<native_shader::metadata::Product>;

#[derive(Clone, Copy)]
pub(super) struct Device {
    pub(super) caps: vk::NativeCapabilities,
    sampled_capacity: u32,
    fault_source: Option<[u8; 32]>,
}

impl Device {
    pub(super) fn current(owner: &Executor) -> Self {
        Self {
            caps: owner.gpu.native_capabilities(),
            sampled_capacity: owner.gpu.native_sampled_capacity_limit(true),
            fault_source: owner.programs.fault_source,
        }
    }

    pub(super) fn specialization(
        self,
        root: &Path,
        key: RequestKey,
    ) -> Result<Option<(n::Source, n::Specialization)>, Error> {
        let request = n::GraphicsRequest::load(root, key).map_err(Error::Unsupported)?;
        let source = request.load_source(root).map_err(Error::Unsupported)?;
        let stage = source.info().map_err(shader_error)?.stage;
        let flags = native_shader::flags(stage);
        if stage == n::Stage::Compute
            || !self.caps.shader_stages.contains(flags)
            || self.fault_source == Some(source.identity())
        {
            eprintln!(
                "nvn: retained graphics PSO unavailable stage={stage:?} diagnostic_or_unsupported=true; ordinary live dependency retained"
            );
            return Ok(None);
        }
        let subgroup = if self.caps.subgroup32_stages.contains(flags) {
            32
        } else {
            self.caps.subgroup_size
        };
        let mut spec = request.for_device(
            subgroup,
            self.caps.dynamic_texture_offsets,
            self.caps.cooperative_matrix,
            self.caps.preserved_float16,
            self.caps.denorm_flush_32,
        );
        native_shader::images::graphics_image_counts(stage, &mut spec, self.sampled_capacity);
        Ok(Some((source, spec)))
    }
}

pub(super) struct Checked {
    source: n::Source,
    spec: n::Specialization,
    declarations: Arc<[g::DescriptorBinding]>,
    artifact: Arc<n::Artifact>,
    analysis: Result<Arc<n::Analysis>, Error>,
}

impl Checked {
    pub(super) fn load(
        compiler: &mut n::Compiler,
        key: RequestKey,
        source: n::Source,
        spec: n::Specialization,
        projected: bool,
    ) -> Result<Option<Self>, Error> {
        let stage = source.info().map_err(shader_error)?.stage;
        let Some(artifact) = compiler
            .load_prepared(&source, &spec)
            .map_err(shader_error)?
        else {
            eprintln!(
                "nvn: retained graphics PSO current product unavailable request={key:02x?} projected={projected}; ordinary live dependency retained"
            );
            return Ok(None);
        };
        let declarations = native_shader::images::declarations(
            stage,
            &spec.images,
            &spec.samplers,
            spec.runtime_sampled_images,
        )
        .into();
        // The owner reports this error only after representative persistence.
        let analysis = source.analysis().map_err(shader_error);
        Ok(Some(Self {
            source,
            spec,
            declarations,
            artifact,
            analysis,
        }))
    }

    pub(super) fn publish(
        self,
        owner: &mut Executor,
        device: Device,
        observed: bool,
    ) -> Result<Product, Error> {
        // A live occupancy may reuse this executable and name its representative
        // in a whole-draw recipe. Transient workers and hypotheses never persist it.
        if observed {
            owner
                .programs
                .compiler
                .remember_live_request(&self.source, &self.spec)
                .map_err(shader_error)?;
        }
        owner.programs.products.get(
            self.source.identity(),
            &self.analysis?,
            self.spec,
            self.declarations,
            device.caps,
            |_| Ok(self.artifact),
        )
    }
}

fn shader_error(error: impl std::fmt::Display) -> Error {
    Error::Unsupported(error.to_string())
}

type Receipt = Result<Option<Checked>, Error>;
type Work = (RequestKey, mpsc::Sender<Receipt>, Arc<AtomicBool>);

enum Stage {
    Pending(mpsc::Receiver<Receipt>),
    Ready(Option<Product>),
}

#[derive(Default)]
struct Stats {
    links: usize,
    jobs: usize,
    wait: Duration,
}

pub(super) struct Window<'a> {
    stages: HashMap<RequestKey, Stage>,
    reuse: &'a mut HashMap<RequestKey, Weak<native_shader::metadata::Product>>,
    stats: &'a mut Stats,
    device: Device,
    cancel: Arc<AtomicBool>,
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        // Earlier missing stages can leave later links without a consumer.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Window<'_> {
    pub(super) fn get(
        &mut self,
        owner: &mut Executor,
        key: RequestKey,
        mut service: impl FnMut(&mut Executor) -> Result<(), Error>,
    ) -> Result<Option<Product>, Error> {
        let slot = self.stages.get_mut(&key).expect("admitted graphics stage");
        if let Stage::Pending(rx) = slot {
            let receipt = loop {
                let start = Instant::now();
                let result = rx.recv_timeout(POLL_INTERVAL);
                self.stats.wait += start.elapsed();
                match result {
                    Ok(result) => break result?,
                    Err(mpsc::RecvTimeoutError::Timeout) => service(owner)?,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(worker_stopped()),
                }
            };
            let product = receipt
                .map(|stage| stage.publish(owner, self.device, true))
                .transpose()?;
            if let Some(product) = &product {
                if self.reuse.len() < REUSE_LIMIT {
                    self.reuse.insert(key, Arc::downgrade(product));
                }
            }
            *slot = Stage::Ready(product);
        }
        let Stage::Ready(product) = slot else {
            unreachable!()
        };
        Ok(product.clone())
    }
}

fn worker_stopped() -> Error {
    Error::Unsupported("retained graphics stage preparation worker stopped".into())
}

pub(super) fn run(
    owner: &mut Executor,
    root: &Path,
    paths: &[std::path::PathBuf],
    mut visit: impl FnMut(
        &mut Executor,
        &mut Window<'_>,
        usize,
        &Path,
        Record,
        [u8; 32],
    ) -> Result<(), Error>,
) -> Result<(), Error> {
    let started = Instant::now();
    let device = Device::current(owner);
    let template = owner.programs.compiler.fork_worker();
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS)
        .min(paths.len());
    let mut stats = Stats::default();
    // The retained record codec admits at most eight links per record.
    let (tx, rx) = mpsc::sync_channel::<Work>(RECORDS_AHEAD * 8);
    let rx = Arc::new(Mutex::new(rx));
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for index in 0..workers {
            let rx = rx.clone();
            let mut compiler = template.fork_worker();
            // A spawn failure must reach the common sender-drop/join path.
            handles.push(
                thread::Builder::new()
                    .name(format!("retained-stage-{index}"))
                    .spawn_scoped(scope, move || {
                        loop {
                            let work = rx.lock().unwrap().recv();
                            let Ok((key, result, cancel)) = work else {
                                break;
                            };
                            if cancel.load(Ordering::Relaxed) {
                                continue;
                            }
                            let receipt =
                                device
                                    .specialization(root, key)
                                    .and_then(|input| match input {
                                        Some((source, spec)) => {
                                            Checked::load(&mut compiler, key, source, spec, false)
                                        }
                                        None => Ok(None),
                                    });
                            let _ = result.send(receipt);
                        }
                    }),
            );
            if handles.last().is_some_and(Result::is_err) {
                break;
            }
        }
        drop(rx);
        let result = (|| {
            if let Some(error) = handles.iter().find_map(|h| h.as_ref().err()) {
                return Err(Error::Unsupported(format!(
                    "spawn retained graphics stage worker: {error}"
                )));
            }
            let mut reuse: HashMap<RequestKey, Weak<native_shader::metadata::Product>> =
                HashMap::new();
            for (chunk, paths) in paths.chunks(RECORDS_AHEAD).enumerate() {
                reuse.retain(|_, product| product.strong_count() != 0);
                let mut window = Window {
                    stages: HashMap::new(),
                    reuse: &mut reuse,
                    stats: &mut stats,
                    device,
                    cancel: Arc::new(AtomicBool::new(false)),
                };
                let mut records = Vec::with_capacity(paths.len());
                // At most one window of checked sources/artifacts can await consumption.
                // Read ahead without surfacing a later record error ahead of the prefix.
                for path in paths {
                    let record = load_graphics_record(path);
                    if let Ok((record, _)) = &record {
                        for &key in &record.requests {
                            window.stats.links += 1;
                            if let std::collections::hash_map::Entry::Vacant(slot) =
                                window.stages.entry(key)
                            {
                                if let Some(product) =
                                    window.reuse.get(&key).and_then(Weak::upgrade)
                                {
                                    slot.insert(Stage::Ready(Some(product)));
                                } else {
                                    let (result, receipt) = mpsc::channel();
                                    tx.send((key, result, window.cancel.clone()))
                                        .map_err(|_| worker_stopped())?;
                                    slot.insert(Stage::Pending(receipt));
                                    window.stats.jobs += 1;
                                }
                            }
                        }
                    }
                    let failed = record.is_err();
                    records.push(record);
                    if failed {
                        break;
                    }
                }
                for (offset, (path, record)) in paths.iter().zip(records).enumerate() {
                    let (record, source) = record?;
                    visit(
                        owner,
                        &mut window,
                        chunk * RECORDS_AHEAD + offset,
                        path,
                        record,
                        source,
                    )?;
                }
            }
            Ok(())
        })();
        drop(tx);
        let mut panicked = false;
        for handle in handles.into_iter().flatten() {
            panicked |= handle.join().is_err();
        }
        result?;
        if panicked {
            Err(worker_stopped())
        } else {
            Ok(())
        }
    })?;
    eprintln!(
        "nvn: retained graphics exact stage preparation workers={workers} stage_links={} stage_jobs={} owner_stage_wait_ms={} wall_ms={}",
        stats.links,
        stats.jobs,
        stats.wait.as_millis(),
        started.elapsed().as_millis(),
    );
    Ok(())
}
