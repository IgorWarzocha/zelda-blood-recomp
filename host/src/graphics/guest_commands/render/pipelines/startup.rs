//! Offline native graphics preparation retains the ordinary checked producers.
mod dispatch;
pub(super) mod record;
mod residency {
    //! Keep prepared driver handles while the startup working set fits. The
    //! process and heap deltas include other startup allocations as well as PSOs.
    use nvn::Device;
    use platform::memory::{memory_headroom, resident_bytes};

    pub(super) struct Residency {
        ceilings: Option<(u64, u64)>,
        checked: usize,
        room: bool,
    }

    impl Residency {
        pub fn new(device: &Device) -> Self {
            let ceilings = (|| {
                let rss = resident_bytes()?;
                let available = memory_headroom()?.available_bytes;
                let [used, budget] = device.local_memory_budget()?;
                Some((
                    rss.saturating_add((available / 16).min(1024 << 20)),
                    used.saturating_add((budget.saturating_sub(used) / 48).min(256 << 20)),
                ))
            })();
            if ceilings.is_none() {
                eprintln!(
                    "nvn: missing host/device headroom for graphics startup residency; retaining at most 128 prepared handles"
                );
            }
            Self {
                ceilings,
                checked: 0,
                room: true,
            }
        }

        pub fn retain(&mut self, device: &Device, installed: usize) -> bool {
            let Some((rss_max, local_max)) = self.ceilings else {
                return installed < 128;
            };
            if self.checked.is_multiple_of(32) {
                self.room = resident_bytes().is_some_and(|rss| rss < rss_max)
                    && device.local_memory_budget().is_some_and(|[used, budget]| {
                        used < local_max.min(budget.saturating_sub(budget / 5))
                    });
            }
            self.checked += 1;
            self.room
        }
    }
}
use super::*;
use crate::graphics::guest_commands::State;
use dispatch::{Dispatcher, Install, Totals};
use std::{
    fs,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const RETAINED_STAGES: usize = 64;

impl State {
    pub(in crate::graphics) fn initialize_pipelines(
        &mut self,
        shaders: &mut guest_shaders::State,
        root: &Path,
    ) {
        let work = crate::graphics::pipeline_work::DriverWork::new(self.wake.clone());
        self.render.pipelines.root = Some(root.to_path_buf());
        self.render.pipelines.live.bind_work(work.clone());
        shaders.bind_pipeline_work(work);
    }

    pub(crate) fn prepare_graphics_startup(
        &mut self,
        shaders: &mut guest_shaders::State,
        device: &mut Device,
        root: &Path,
        selected: Option<&[std::path::PathBuf]>,
        mut progress: impl FnMut(&mut Device, usize, usize) -> Result<(), BootFault>,
    ) -> Result<bool, BootFault> {
        let paths = match selected {
            Some(files) => files.to_vec(),
            None => inventory(root)?,
        };
        let total = paths.len();
        let compiler = device.pipeline_compiler();
        let probe = if std::env::var_os("ZELDA_DRIVER_FRAGMENT_PART_PROBE").is_some() {
            if selected.is_none() || total != 1 || !platform::replay_cache_only() {
                return Err(fault(
                    "fragment part probe requires one exact cache-only graphics recipe",
                ));
            }
            Some(device.preparation())
        } else {
            None
        };
        let (ok, covered) = if total == 0 {
            (true, std::collections::HashSet::new())
        } else {
            let started = Instant::now();
            let workers = guest_shaders::startup_workers(total).max(1);
            let mut residency = residency::Residency::new(device);
            let cancel = AtomicBool::new(false);
            let measurements = Measurements::default();
            let (totals, covered) = std::thread::scope(|scope| {
                let (send, work) = mpsc::channel();
                let (out, replies) = mpsc::channel();
                let queue = Arc::new(Mutex::new(work));
                let _cancel = CancelOnDrop(&cancel);
                for _ in 0..workers {
                    let queue = queue.clone();
                    let out = out.clone();
                    let mut shaders = shaders.fork_graphics_startup(root, compiler.caps());
                    let compiler = compiler.clone();
                    let cancel = &cancel;
                    let measurements = &measurements;
                    let probe = probe.as_ref();
                    scope.spawn(move || {
                        while !cancel.load(Ordering::Acquire) {
                            let Ok(job) = queue.lock().unwrap().recv() else {
                                break;
                            };
                            let reply = match job {
                                Work::Stage(key) => {
                                    let _running = measurements.stage.enter();
                                    let result = shaders.prepare(key, cancel).and_then(|product| {
                                        if let Some(product) = &product {
                                            product.qualify(compiler.caps())?;
                                        }
                                        Ok(product)
                                    });
                                    Reply::Stage(key, result)
                                }
                                Work::Driver { mut job, artifacts } => {
                                    let refs = artifacts.each_ref().map(Option::as_ref);
                                    let result = job
                                        .install(&compiler, refs, workers, cancel, measurements)
                                        .and_then(|installed| {
                                            if let (
                                                Some(preparation),
                                                Install::Created(installed),
                                            ) = (probe, &installed)
                                            {
                                                job.probe_fragment_part(
                                                    preparation,
                                                    installed,
                                                    refs,
                                                )?;
                                            }
                                            Ok(installed)
                                        });
                                    Reply::Driver(job, result)
                                }
                            };
                            if out.send(reply).is_err() {
                                break;
                            }
                        }
                    });
                }
                drop(out);
                let mut dispatch = Dispatcher::new(paths, workers, compiler.caps(), &send);
                progress(device, 0, total)?;
                let mut last_progress = Instant::now();
                loop {
                    dispatch.fill(compiler.caps())?;
                    if dispatch.finished() {
                        break;
                    }
                    match replies.recv_timeout(Duration::from_millis(75)) {
                        Ok(reply) => dispatch.receive(
                            reply,
                            shaders,
                            self.render.pipelines.installed.get_mut().unwrap(),
                            &mut residency,
                            device,
                        )?,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(fault("native graphics preparation workers stopped"));
                        }
                    }
                    if last_progress.elapsed() >= Duration::from_millis(75) {
                        progress(device, dispatch.totals.done, total)?;
                        last_progress = Instant::now();
                    }
                }
                progress(device, total, total)?;
                Ok::<_, BootFault>((
                    std::mem::take(&mut dispatch.totals),
                    std::mem::take(&mut dispatch.covered_requests),
                ))
            })?;
            let Totals {
                installed,
                driver_only,
                duplicate,
                incompatible,
                missing,
                errors,
                retried,
                pressure,
                ..
            } = totals;
            eprintln!(
                "nvn: graphics startup inventory={total} resident={installed} driver_prepared={driver_only} duplicate={duplicate} incompatible={incompatible} missing_current_stage={missing} errors={errors} pressure_retried={retried} pressure_deferred={pressure} workers={workers} stage_peak={} driver_peak={} ms={}; exact observed executable keys, no guessed state",
                measurements.stage.peak.load(Ordering::Relaxed),
                measurements.driver.peak.load(Ordering::Relaxed),
                started.elapsed().as_millis(),
            );
            let ok = missing == 0
                && errors == 0
                && pressure == 0
                && (selected.is_none() || incompatible == 0);
            (ok, covered)
        };
        if selected.is_none()
            && compiler.caps().graphics_pipeline_library
            && compiler.caps().graphics_descriptor_heap
        {
            prewarm_stage_libraries(shaders, device, &compiler, root, &covered, &mut progress)?;
        }
        Ok(ok)
    }
}

enum StagePrewarmOutcome {
    Compiled,
    Cached,
    Skipped,
}

fn roster_graphics_requests(
    root: &Path,
    covered: &std::collections::HashSet<Request>,
) -> Result<Vec<Request>, BootFault> {
    use std::io::{BufRead, BufReader};
    let path = root.join("observed-shader-roster.tsv");
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(fault(error)),
    };
    let mut keys = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(fault)?;
        let mut cols = line.split('\t');
        let (_source, kind, record) = (cols.next(), cols.next(), cols.next());
        if kind != Some("graphics") || cols.next().is_some() {
            continue;
        }
        let Some(hex) = record.filter(|s| s.len() == 64 && s.is_ascii()) else {
            continue;
        };
        let mut key = [0u8; 32];
        let mut valid = true;
        for (i, byte) in key.iter_mut().enumerate() {
            match u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16) {
                Ok(v) => *byte = v,
                Err(_) => {
                    valid = false;
                    break;
                }
            }
        }
        if valid && !covered.contains(&key) && seen.insert(key) {
            keys.push(key);
        }
    }
    Ok(keys)
}

fn prewarm_stage_libraries(
    shaders: &guest_shaders::State,
    device: &mut Device,
    compiler: &PipelineCompiler,
    root: &Path,
    covered: &std::collections::HashSet<Request>,
    progress: &mut impl FnMut(&mut Device, usize, usize) -> Result<(), BootFault>,
) -> Result<(), BootFault> {
    let keys = roster_graphics_requests(root, covered)?;
    let observed = keys.len();
    if observed == 0 {
        return Ok(());
    }
    let started = Instant::now();
    let workers = guest_shaders::startup_workers(observed).max(1);
    let cancel = AtomicBool::new(false);
    let next_idx = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let compiled = AtomicUsize::new(0);
    let cached = AtomicUsize::new(0);
    let skipped = AtomicUsize::new(0);
    let errors = AtomicUsize::new(0);
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let _cancel = CancelOnDrop(&cancel);
        for _ in 0..workers {
            let mut worker_shaders = shaders.fork_graphics_startup(root, compiler.caps());
            let compiler = compiler.clone();
            let keys = &keys;
            let next_idx = &next_idx;
            let done = &done;
            let compiled = &compiled;
            let cached = &cached;
            let skipped = &skipped;
            let errors = &errors;
            let cancel = &cancel;
            let done_tx = done_tx.clone();
            scope.spawn(move || {
                while !cancel.load(Ordering::Acquire) {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some(&key) = keys.get(idx) else {
                        break;
                    };
                    match prewarm_one_stage(
                        &mut worker_shaders,
                        &compiler,
                        key,
                        workers,
                        cancel,
                    ) {
                        Ok(StagePrewarmOutcome::Compiled) => {
                            compiled.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(StagePrewarmOutcome::Cached) => {
                            cached.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(StagePrewarmOutcome::Skipped) => {
                            skipped.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(error) => {
                            if errors.fetch_add(1, Ordering::Relaxed) == 0 {
                                eprintln!("nvn: graphics stage library prewarm error: {error:?}");
                            }
                        }
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
                let _ = done_tx.send(());
            });
        }
        drop(done_tx);
        progress(device, 0, observed)?;
        let mut active_workers = workers;
        while active_workers > 0 {
            match done_rx.recv_timeout(Duration::from_millis(75)) {
                Ok(()) => active_workers -= 1,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    progress(device, done.load(Ordering::Relaxed).min(observed), observed)?;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        progress(device, observed, observed)?;
        Ok::<_, BootFault>(())
    })?;
    eprintln!(
        "nvn: graphics stage library prewarm observed={observed} compiled={} cached={} skipped={} errors={} workers={workers} ms={}",
        compiled.load(Ordering::Relaxed),
        cached.load(Ordering::Relaxed),
        skipped.load(Ordering::Relaxed),
        errors.load(Ordering::Relaxed),
        started.elapsed().as_millis(),
    );
    Ok(())
}

fn prewarm_one_stage(
    shaders: &mut guest_shaders::GraphicsStartupWorker,
    compiler: &PipelineCompiler,
    key: Request,
    workers: usize,
    cancel: &AtomicBool,
) -> Result<StagePrewarmOutcome, BootFault> {
    use platform::memory::{DriverAdmission, DriverAdmissionRequest, DriverKind};
    let Some(product) = shaders.prepare(key, cancel)? else {
        return Ok(StagePrewarmOutcome::Skipped);
    };
    product.qualify(compiler.caps())?;
    if product.artifact.interface.writes_shading_rate
        || !matches!(
            product.artifact.stage,
            n::Stage::Vertex | n::Stage::Fragment | n::Stage::Mesh
        )
    {
        return Ok(StagePrewarmOutcome::Skipped);
    }
    let layout = guest_shaders::stage_layout(product.artifact.stage, &product.spec);
    let schema = BindingLayout::graphics_schema(&layout, compiler.caps());
    let stage = guest_shaders::device_stage(&product.artifact, compiler.caps());
    let mut request = DriverAdmissionRequest::for_pipeline(
        product.artifact.spirv.len(),
        DriverKind::Graphics,
        workers,
        true,
    );
    let mut permit = loop {
        match request.poll(cancel).map_err(fault)? {
            DriverAdmission::Granted(permit) => break permit,
            DriverAdmission::Waiting(wait) if wait.active != 0 || !wait.ordered => {
                request.wait_for_change(cancel).map_err(fault)?;
            }
            DriverAdmission::Waiting(_) => return Ok(StagePrewarmOutcome::Skipped),
        }
    };
    let compiled = compiler
        .prewarm_graphics_stage(&stage, product.artifact.fingerprint, &schema)
        .map_err(fault)?;
    permit.driver_completed();
    Ok(if compiled {
        StagePrewarmOutcome::Compiled
    } else {
        StagePrewarmOutcome::Cached
    })
}

fn inventory(root: &Path) -> Result<Vec<std::path::PathBuf>, BootFault> {
    let mut paths = Vec::new();
    // Only explicit broad preparation walks either historical directory.
    for (order, directory) in ["nvn-device-graphics", "native-graphics-pipelines"]
        .into_iter()
        .enumerate()
    {
        let entries = match fs::read_dir(root.join(directory)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(fault(e)),
        };
        for entry in entries {
            let entry = entry.map_err(fault)?;
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "pipeline") {
                paths.push((
                    order,
                    entry.metadata().and_then(|m| m.modified()).ok(),
                    path,
                ));
            }
        }
    }
    paths.sort_unstable();
    Ok(paths.into_iter().map(|(_, _, path)| path).collect())
}

type Request = [u8; 32];
type Artifacts = super::StageSet<Arc<n::Artifact>>;
type StageReply = Result<Option<guest_shaders::GraphicsStartupProduct>, BootFault>;

enum Work {
    Stage(Request),
    Driver {
        job: Box<dispatch::Job>,
        artifacts: Artifacts,
    },
}

enum Reply {
    Stage(Request, StageReply),
    Driver(Box<dispatch::Job>, Result<dispatch::Install, InstallError>),
}

#[derive(Default)]
struct Measurements {
    stage: Activity,
    driver: Activity,
}

#[derive(Default)]
struct Activity {
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl Activity {
    fn enter(&self) -> Active<'_> {
        let n = self.active.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(n, Ordering::Relaxed);
        Active(self)
    }
}

struct Active<'a>(&'a Activity);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

struct CancelOnDrop<'a>(&'a AtomicBool);
impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
