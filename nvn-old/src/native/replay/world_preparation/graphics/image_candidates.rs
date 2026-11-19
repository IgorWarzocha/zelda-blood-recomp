//! Shared checked CPU worker ownership for optional graphics interfaces.
use super::*;

#[derive(Default)]
pub(super) struct Progress {
    pub total: AtomicUsize,
    pub completed: AtomicUsize,
    projection: AtomicBool,
}

impl Progress {
    pub fn caption(&self) -> &'static str {
        if self.projection.load(Ordering::Acquire) {
            "IMAGE INTERFACES"
        } else {
            "SHADER CANDIDATES"
        }
    }
}

pub(super) struct Job {
    pub rank: usize,
    pub source: [u8; 32],
    pub prior: [u8; 32],
    pub identity: [u8; 32],
    pub input: Input,
}

pub(super) enum Input {
    Specialization(n::Specialization),
    Projection(super::image_projection::Input),
}

pub(super) struct Batch {
    pub label: &'static str,
    pub work: String,
    pub jobs: Vec<Job>,
    pub generated: usize,
    pub quota_declined: usize,
    pub budget: Option<Duration>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    batch: Batch,
    root: &Path,
    target: CpuPreparationTarget,
    template: &n::Compiler,
    cancel: &AtomicBool,
    progress: &Progress,
    workers: usize,
) -> Vec<n::Compiler> {
    let Batch {
        label,
        work,
        jobs,
        generated,
        quota_declined,
        budget,
    } = batch;
    let total = jobs.len();
    progress.total.store(0, Ordering::Release);
    progress.completed.store(0, Ordering::Release);
    progress
        .projection
        .store(label == "image projection", Ordering::Release);
    progress.total.store(total, Ordering::Release);
    if total == 0 || cancel.load(Ordering::Acquire) {
        eprintln!(
            "nvn: {label} preparation complete work={work} generated={generated} selected={total} attempted=0 checked_warm=0 compiled=0 unavailable=0 quota_declined={quota_declined} unattempted={total} installed=0 cancelled={}; no optional child started",
            cancel.load(Ordering::Acquire),
        );
        return Vec::new();
    }
    let next = AtomicUsize::new(0);
    let attempted = AtomicUsize::new(0);
    let phase_cancel = AtomicBool::new(false);
    let workers = workers.max(1).min(total);
    let (tx, rx) = mpsc::sync_channel(workers * 2);
    let started = Instant::now();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..workers {
            let (next, jobs, attempted) = (&next, &jobs, &attempted);
            let phase_cancel = &phase_cancel;
            let tx = tx.clone();
            let mut compiler = template.fork_worker();
            handles.push(scope.spawn(move || {
                while !phase_cancel.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire)
                        || budget.is_some_and(|limit| started.elapsed() >= limit)
                    {
                        phase_cancel.store(true, Ordering::Release);
                        break;
                    }
                    let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    attempted.fetch_add(1, Ordering::Relaxed);
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        product(root, job, target, &mut compiler, phase_cancel)
                    }))
                    .unwrap_or_else(|_| Err("image candidate worker panicked".into()));
                    if tx.send((job, result)).is_err() {
                        break;
                    }
                }
                compiler
            }));
        }
        drop(tx);
        let (mut warm, mut compiled, mut unavailable) = (0, 0, 0);
        loop {
            if cancel.load(Ordering::Acquire)
                || budget.is_some_and(|limit| started.elapsed() >= limit)
            {
                // The existing isolated worker stops/reaps its owned process
                // group before returning and releasing compilation credits.
                phase_cancel.store(true, Ordering::Release);
            }
            let (job, result) = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match result {
                Ok((rebuilt, fingerprint)) => {
                    compiled += usize::from(rebuilt);
                    warm += usize::from(!rebuilt);
                    eprintln!(
                        "nvn: {label} artifact source={} prior={} canonical={} fingerprint={} rank={} rebuilt={rebuilt} checked=true installed=false",
                        hex(&job.source),
                        hex(&job.prior),
                        hex(&job.identity),
                        hex(&fingerprint),
                        job.rank,
                    );
                }
                Err(detail) => {
                    unavailable += 1;
                    let detail: String = detail.chars().take(512).collect();
                    eprintln!(
                        "nvn: {label} unavailable source={} canonical={} rank={} detail={detail:?}; exact live fallback retained",
                        hex(&job.source),
                        hex(&job.identity),
                        job.rank,
                    );
                }
            }
            progress.completed.fetch_add(1, Ordering::Release);
        }
        let mut compilers = Vec::new();
        for handle in handles {
            match handle.join() {
                Ok(compiler) => compilers.push(compiler),
                Err(_) => {
                    eprintln!("nvn: {label} supervisor panicked; exact live fallback retained")
                }
            }
        }
        let attempted = attempted.load(Ordering::Acquire);
        for job in jobs.iter().skip(attempted) {
            eprintln!(
                "nvn: {label} unattempted source={} canonical={} rank={} deadline={} cancelled={}; no checked artifact or installation claim",
                hex(&job.source),
                hex(&job.identity),
                job.rank,
                budget.is_some_and(|limit| started.elapsed() >= limit),
                cancel.load(Ordering::Acquire),
            );
        }
        eprintln!(
            "nvn: {label} preparation complete work={work} generated={generated} selected={total} attempted={attempted} checked_warm={warm} compiled={compiled} unavailable={unavailable} quota_declined={quota_declined} unattempted={} installed=0 budget_ms={} budget_ended={} elapsed_ms={}; CPU artifacts only, all optional workers joined",
            total.saturating_sub(attempted),
            budget.map_or(0, |limit| limit.as_millis()),
            budget.is_some_and(|limit| started.elapsed() >= limit),
            started.elapsed().as_millis(),
        );
        compilers
    })
}

fn product(
    root: &Path,
    job: &Job,
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<(bool, [u8; 32]), String> {
    let source = n::Source::load_native(root, &job.source)?;
    let spec = match &job.input {
        Input::Specialization(spec) => std::borrow::Cow::Borrowed(spec),
        Input::Projection(input) => {
            std::borrow::Cow::Owned(input.specialization(root, job.prior, &source, target)?)
        }
    };
    if n::compilation_identity(&source, &spec).map_err(|error| error.to_string())? != job.identity {
        return Err("image candidate canonical identity changed".into());
    }
    let outcome = isolated::asset_candidate(source, &spec, target, compiler, cancel)?;
    let source = n::Source::load_native(root, &job.source)?;
    let artifact = compiler
        .load_prepared(&source, &spec)
        .map_err(|error| error.to_string())?
        .ok_or("image candidate returned without checked artifact")?;
    Ok((
        matches!(outcome, isolated::GraphicsOutcome::Rebuilt),
        artifact.fingerprint,
    ))
}

pub(super) fn rejection(error: &n::ImagePreparationRejection) -> &'static str {
    use n::ImagePreparationRejection::*;
    match error {
        Source(_) => "source",
        UnsupportedStage => "stage",
        MutableSource => "mutable-source",
        ImageUses => "image-uses",
        IncompleteOrigins => "incomplete-origins",
        UnboundedOrigins => "unbounded-origins",
        TypedGroups => "typed-groups",
        SamplerPolicy => "sampler-policy",
        RuntimeArrayUnavailable => "runtime-array-unavailable",
        CanonicalIdentity(_) => "canonical-identity",
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
