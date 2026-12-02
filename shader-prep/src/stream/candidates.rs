//! Asset-proved vertex layouts and bounded original variants share the CPU work stream.
mod metadata;
mod planning;
pub(super) mod selected;

use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

struct Variant {
    original: [u8; 32],
    spec: n::Specialization,
    /// Shared profile-group IDs, never expanded material-member indices.
    profiles: Vec<usize>,
}

struct Job {
    identity: [u8; 32],
    variants: Vec<Variant>,
    original_variant: Option<OriginalVariant>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum OriginalVariant {
    MixedSampled,
    GuardedConstants,
}

#[derive(Default)]
pub(super) struct Candidates {
    jobs: Vec<Job>,
    pub identity: Option<[u8; 32]>,
    metadata: metadata::Metadata,
}

pub(super) enum Event {
    Ready {
        index: usize,
        identity: [u8; 32],
        fingerprint: [u8; 32],
        originals: Vec<[u8; 32]>,
        /// Metadata declares the product profile namespace as profile_groups.
        profiles: Vec<usize>,
        files: Vec<(PathBuf, [u8; 32])>,
        warm: bool,
    },
    Unavailable {
        index: usize,
        identity: [u8; 32],
        detail: String,
    },
}

#[derive(Default)]
pub(super) struct Stats {
    pub artifacts: usize,
    pub unavailable: usize,
    pub warm: usize,
}

impl Candidates {
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn job_identity(&self, index: usize) -> Option<[u8; 32]> {
        self.jobs.get(index).map(|job| job.identity)
    }

    pub fn mixed_sampled_original(&self, index: usize) -> Option<[u8; 32]> {
        self.original_for(index, OriginalVariant::MixedSampled)
    }

    pub fn guarded_constants_original(&self, index: usize) -> Option<[u8; 32]> {
        self.original_for(index, OriginalVariant::GuardedConstants)
    }

    fn original_for(&self, index: usize, kind: OriginalVariant) -> Option<[u8; 32]> {
        let job = self.jobs.get(index)?;
        (job.original_variant == Some(kind)).then(|| job.variants[0].original)
    }

    pub fn metadata(&self) -> String {
        self.metadata.json(self.identity.as_ref())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn publish(
        &self,
        root: &Path,
        assigned: &[usize],
        offset: usize,
        target: CpuPreparationTarget,
        compiler: &mut n::Compiler,
        coverage: &mut coverage::Coverage,
        receipts: &mut dyn Write,
    ) -> Result<Stats, Error> {
        let mut stats = Stats::default();
        let workers = self.compile(root, assigned, target, compiler, |event| {
            let Some(event) = event else {
                return Ok(());
            };
            let (index, identity, outcome, fingerprint, detail, files) = match event {
                Event::Ready {
                    index,
                    identity,
                    fingerprint,
                    originals,
                    profiles,
                    files,
                    warm,
                } => {
                    stats.artifacts += 1;
                    stats.warm += usize::from(warm);
                    coverage.candidate_artifact(identity, &originals, &profiles, fingerprint, warm);
                    (
                        index,
                        identity,
                        "candidate",
                        Some(hex(&fingerprint)),
                        None,
                        files,
                    )
                }
                Event::Unavailable {
                    index,
                    identity,
                    detail,
                } => {
                    stats.unavailable += 1;
                    coverage.candidate_unavailable(identity, &detail);
                    (
                        index,
                        identity,
                        "unavailable",
                        None,
                        Some(detail),
                        Vec::new(),
                    )
                }
            };
            super::publication::publish_outcome(
                receipts,
                index + offset,
                &identity,
                outcome,
                fingerprint.as_deref(),
                detail.as_deref(),
                &files,
            )
        })?;
        for worker in workers {
            compiler
                .merge_prepared(worker)
                .map_err(|e| super::stream::failure(e.to_string()))?;
        }
        Ok(stats)
    }

    pub fn work_bytes(&self, output: &mut Vec<u8>) {
        output.extend_from_slice(b"NVN-ASSET-VERTEX-CANDIDATES-2");
        if let Some(identity) = self.identity {
            output.extend_from_slice(&identity);
        }
        for job in &self.jobs {
            output.extend_from_slice(&job.identity);
        }
    }

    pub fn compile(
        &self,
        root: &Path,
        assigned: &[usize],
        target: CpuPreparationTarget,
        template: &n::Compiler,
        mut consume: impl FnMut(Option<Event>) -> Result<(), Error>,
    ) -> Result<Vec<n::Compiler>, Error> {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        let workers = cpus.clamp(1, 32).min(assigned.len());
        let next = AtomicUsize::new(0);
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel(workers.max(1) * 2);
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers {
                let tx = tx.clone();
                let mut compiler = template.fork_worker();
                let (next, cancel) = (&next, &cancel);
                handles.push(scope.spawn(move || {
                    while !cancel.load(Ordering::Acquire) {
                        let Some(&index) = assigned.get(next.fetch_add(1, Ordering::Relaxed))
                        else {
                            break;
                        };
                        let job = &self.jobs[index];
                        let ready = self.product(root, job, target, &mut compiler, cancel);
                        let event = match ready {
                            Ok((fingerprint, files, warm)) => Event::Ready {
                                index,
                                identity: job.identity,
                                fingerprint,
                                files,
                                warm,
                                originals: job.variants.iter().map(|v| v.original).collect(),
                                profiles: job
                                    .variants
                                    .iter()
                                    .flat_map(|v| v.profiles.iter().copied())
                                    .collect::<BTreeSet<_>>()
                                    .into_iter()
                                    .collect(),
                            },
                            Err(detail) => Event::Unavailable {
                                index,
                                identity: job.identity,
                                detail,
                            },
                        };
                        if tx.send(event).is_err() {
                            break;
                        }
                    }
                    compiler
                }));
            }
            drop(tx);
            let mut failure = None;
            loop {
                let event = match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(event) => Some(event),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if failure.is_none() {
                    if let Err(error) = consume(event) {
                        cancel.store(true, Ordering::Release);
                        failure = Some(error);
                    }
                }
            }
            let mut compilers = Vec::new();
            for handle in handles {
                match handle.join() {
                    Ok(compiler) => compilers.push(compiler),
                    Err(_) => {
                        failure.get_or_insert_with(|| {
                            super::stream::failure("asset candidate worker panicked")
                        });
                    }
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
            Ok(compilers)
        })
    }

    fn product(
        &self,
        root: &Path,
        job: &Job,
        target: CpuPreparationTarget,
        compiler: &mut n::Compiler,
        cancel: &AtomicBool,
    ) -> Result<([u8; 32], Vec<(PathBuf, [u8; 32])>, bool), String> {
        let first = &job.variants[0];
        let source = n::Source::load_original(root, &first.original)?;
        let warm = matches!(
            isolated::asset_candidate(source, &first.spec, target, compiler, cancel)?,
            isolated::GraphicsOutcome::Warm
        );
        let mut files = BTreeMap::new();
        let mut fingerprint = None;
        for variant in &job.variants {
            let source = n::Source::load_original(root, &variant.original)?;
            let artifact = compiler
                .load_prepared(&source, &variant.spec)
                .map_err(|e| e.to_string())?
                .ok_or("asset candidate returned without ordinary checked artifact")?;
            if fingerprint.is_some_and(|key| key != artifact.fingerprint) {
                return Err("canonical asset candidate fingerprints differ".into());
            }
            fingerprint = Some(artifact.fingerprint);
            files.extend(
                compiler
                    .prepared_files(&source, &variant.spec)
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok((
            fingerprint.ok_or("empty asset candidate")?,
            files.into_iter().collect(),
            warm,
        ))
    }
}
