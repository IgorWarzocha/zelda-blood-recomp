//! Optional bounded image products, after every observed graphics request joins.
use super::*;
use std::collections::BTreeMap;

const POLICY: &[u8] = b"NVN-UNIFORM-D2-ARRAY-FAMILY-1";

#[derive(Default)]
pub(super) struct Progress {
    pub total: AtomicUsize,
    pub completed: AtomicUsize,
}

struct Family {
    prior: [u8; 32],
    origins: usize,
    candidates: Vec<n::ImagePreparationCandidate>,
}

#[derive(Default)]
struct State {
    examined: usize,
    eligible: usize,
    rejected: BTreeMap<&'static str, usize>,
    sources: BTreeMap<[u8; 32], Family>,
}

#[derive(Default)]
pub(super) struct Catalog(Mutex<State>);

struct Job {
    source: [u8; 32],
    prior: [u8; 32],
    identity: [u8; 32],
    spec: n::Specialization,
}

impl Catalog {
    pub(super) fn consider(&self, prior: [u8; 32], source: &n::Source, spec: &n::Specialization) {
        // Analysis and canonicalization never run under the catalog lock.
        let family = n::image_preparation_family(source, spec);
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.examined += 1;
        let family = match family {
            Ok(family) => family,
            Err(error) => {
                *state.rejected.entry(rejection(&error)).or_default() += 1;
                return;
            }
        };
        state.eligible += 1;
        if family.candidates.len() > n::IMAGE_PREPARATION_FAMILY_LIMIT {
            *state.rejected.entry("family-limit").or_default() += 1;
            return;
        }
        let source = source.identity();
        // One retained constructor per source bounds optional work to six keys.
        // Lowest authenticated request key makes selection independent of worker
        // completion order. Other IO constructors remain ordinary live requests.
        if state
            .sources
            .get(&source)
            .is_none_or(|old| prior < old.prior)
        {
            state.sources.insert(
                source,
                Family {
                    prior,
                    origins: family.uniform_origins,
                    candidates: family.candidates,
                },
            );
        }
    }

    fn jobs(self) -> (String, Vec<Job>) {
        let state = self
            .0
            .into_inner()
            .unwrap_or_else(|error| error.into_inner());
        let mut bytes = POLICY.to_vec();
        let mut jobs = Vec::new();
        let sources = state.sources.len();
        for (source, family) in state.sources {
            bytes.extend_from_slice(&source);
            bytes.extend_from_slice(&family.prior);
            for candidate in family.candidates {
                bytes.extend_from_slice(&candidate.identity);
                eprintln!(
                    "nvn: image family hypothesis source={} prior={} canonical={} uniform_origins={} generated=true compiled=false installed=false",
                    hex(&source),
                    hex(&family.prior),
                    hex(&candidate.identity),
                    family.origins,
                );
                jobs.push(Job {
                    source,
                    prior: family.prior,
                    identity: candidate.identity,
                    spec: candidate.specialization,
                });
            }
        }
        let work = hex(&n::preparation_digest(&bytes));
        eprintln!(
            "nvn: image family inventory policy=uniform-d2-array-1 work={work} examined={} eligible_requests={} sources={sources} generated={} max_per_source={} rejected={:?}; one deterministic retained constructor per source, exact live keys remain authoritative",
            state.examined,
            state.eligible,
            jobs.len(),
            n::IMAGE_PREPARATION_FAMILY_LIMIT,
            state.rejected,
        );
        (work, jobs)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        self,
        root: &Path,
        target: CpuPreparationTarget,
        template: &n::Compiler,
        cancel: &AtomicBool,
        progress: &Progress,
        workers: usize,
    ) -> Vec<n::Compiler> {
        let (work, jobs) = self.jobs();
        let total = jobs.len();
        progress.total.store(total, Ordering::Release);
        if total == 0 || cancel.load(Ordering::Acquire) {
            return Vec::new();
        }
        let next = AtomicUsize::new(0);
        let workers = workers.min(total);
        let (tx, rx) = mpsc::sync_channel(workers.max(1) * 2);
        let started = Instant::now();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers {
                let (next, jobs) = (&next, &jobs);
                let tx = tx.clone();
                let mut compiler = template.fork_worker();
                handles.push(scope.spawn(move || {
                    while !cancel.load(Ordering::Acquire) {
                        let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            product(root, job, target, &mut compiler, cancel)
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
            for (job, result) in rx {
                match result {
                    Ok((rebuilt, fingerprint)) => {
                        compiled += usize::from(rebuilt);
                        warm += usize::from(!rebuilt);
                        eprintln!(
                            "nvn: image family artifact source={} prior={} canonical={} fingerprint={} rebuilt={rebuilt} checked=true installed=false",
                            hex(&job.source),
                            hex(&job.prior),
                            hex(&job.identity),
                            hex(&fingerprint),
                        );
                    }
                    Err(detail) => {
                        unavailable += 1;
                        let detail: String = detail.chars().take(512).collect();
                        eprintln!(
                            "nvn: image family unavailable source={} canonical={} detail={detail:?}; exact live fallback retained",
                            hex(&job.source),
                            hex(&job.identity),
                        );
                    }
                }
                progress.completed.fetch_add(1, Ordering::Release);
            }
            let mut compilers = Vec::new();
            for handle in handles {
                match handle.join() {
                    Ok(compiler) => compilers.push(compiler),
                    Err(_) => eprintln!(
                        "nvn: image family supervisor panicked; exact live fallback retained"
                    ),
                }
            }
            let completed = progress.completed.load(Ordering::Acquire);
            eprintln!(
                "nvn: image family preparation complete work={work} generated={total} checked_warm={warm} compiled={compiled} unavailable={unavailable} unattempted={} installed=0 elapsed_ms={}; CPU artifacts only, ordinary live key and resource validation retained",
                total.saturating_sub(completed),
                started.elapsed().as_millis(),
            );
            compilers
        })
    }
}

fn product(
    root: &Path,
    job: &Job,
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<(bool, [u8; 32]), String> {
    let source = n::Source::load_native(root, &job.source)?;
    if n::compilation_identity(&source, &job.spec).map_err(|error| error.to_string())?
        != job.identity
    {
        return Err("image candidate canonical identity changed".into());
    }
    // The existing candidate route persists only native-candidate-requests and
    // uses the same cancellation-aware admission, child and checked store.
    let outcome = isolated::asset_candidate(source, &job.spec, target, compiler, cancel)?;
    let source = n::Source::load_native(root, &job.source)?;
    let artifact = compiler
        .load_prepared(&source, &job.spec)
        .map_err(|error| error.to_string())?
        .ok_or("image candidate returned without checked artifact")?;
    Ok((
        matches!(outcome, isolated::GraphicsOutcome::Rebuilt),
        artifact.fingerprint,
    ))
}

fn rejection(error: &n::ImagePreparationRejection) -> &'static str {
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
