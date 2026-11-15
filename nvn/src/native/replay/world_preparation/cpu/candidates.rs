//! Asset-proved vertex variants share the ordinary bounded CPU work stream.
use super::publication::string;
use super::*;
use shader::archive::vertex_profiles::{Inventory, VertexProfile};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

struct Variant {
    original: [u8; 32],
    spec: n::Specialization,
    profiles: Vec<usize>,
}

struct Job {
    identity: [u8; 32],
    variants: Vec<Variant>,
}

#[derive(Default)]
pub(super) struct Candidates {
    jobs: Vec<Job>,
    pub identity: Option<[u8; 32]>,
    pub profiles: Vec<String>,
    declarations: Vec<String>,
    pub issues: Vec<String>,
    pub skipped: Vec<String>,
}

pub(super) enum Event {
    Ready {
        index: usize,
        identity: [u8; 32],
        fingerprint: [u8; 32],
        originals: Vec<[u8; 32]>,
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
    pub fn new(
        root: &Path,
        inventory: Option<Inventory>,
        target: CpuPreparationTarget,
        device: Option<graphics::Device>,
        fault: Option<[u8; 32]>,
    ) -> Result<Self, Error> {
        let Some(inventory) = inventory else {
            return Ok(Self::default());
        };
        let mut result = Self {
            identity: Some(inventory.identity),
            issues: inventory.issues,
            profiles: inventory.profiles.iter().map(profile_json).collect(),
            declarations: inventory.declarations.iter().map(|d| format!(
                "{{\"providers\":[{}],\"shader_archive\":{},\"shader_model\":{},\"sha256\":{},\"sources\":[{}]}}",
                d.providers.iter().map(|p| string(p)).collect::<Vec<_>>().join(","),
                string(&d.shader_archive), string(&d.shader_model), string(&hex(&d.digest)),
                d.sources.iter().map(|s| string(&hex(s))).collect::<Vec<_>>().join(",")
            )).collect(),
            ..Self::default()
        };
        let mut sources: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
        for (index, profile) in inventory.profiles.iter().enumerate() {
            if !profile.issues.is_empty() || profile.sources.is_empty() {
                result.skip(
                    index,
                    None,
                    "missing or ambiguous source-linked asset profile",
                );
                continue;
            }
            for original in profile.sources.iter() {
                sources.entry(*original).or_default().push(index);
            }
        }
        let mut groups: BTreeMap<[u8; 32], Job> = BTreeMap::new();
        for (original, profiles) in sources {
            let source = match n::Source::load_original(root, &original) {
                Ok(source) => source,
                Err(error) => {
                    for index in profiles {
                        result.skip(index, Some(original), &error);
                    }
                    continue;
                }
            };
            let prepared = match n::AssetVertexSource::new(&source) {
                Ok(prepared) => prepared,
                Err(error) => {
                    for index in profiles {
                        result.skip(index, Some(original), &error.to_string());
                    }
                    continue;
                }
            };
            // One analysis owner per declared source across every asset profile.
            let mut signatures: BTreeMap<Vec<u8>, Result<(n::Specialization, [u8; 32]), String>> =
                BTreeMap::new();
            let mut variants: BTreeMap<[u8; 32], Variant> = BTreeMap::new();
            for index in profiles {
                let profile = &inventory.profiles[index];
                let inputs: Vec<_> = profile
                    .inputs
                    .iter()
                    .map(|input| n::AssetVertexInput {
                        location: input.location,
                        components: input.components,
                        scalar: input.scalar,
                    })
                    .collect();
                let signature = format!("{inputs:?}").into_bytes();
                let candidate = signatures.entry(signature).or_insert_with(|| {
                    let subgroup_size =
                        device.ok_or("missing execution-device vertex subgroup")?.0[0];
                    let mut candidate = prepared
                        .candidate(
                            &inputs,
                            n::VertexDevice {
                                subgroup_size,
                                dynamic_texture_offsets: target.dynamic_texture_offsets,
                                cooperative_matrix: target.cooperative_matrix,
                                preserved_float16: target.preserved_float16,
                                denorm_flush_32: target.denorm_flush_32,
                            },
                        )
                        .map_err(|e| e.to_string())?;
                    candidate.specialization.fault_capture = fault == Some(source.identity());
                    let key = n::compilation_identity(&source, &candidate.specialization)
                        .map_err(|e| e.to_string())?;
                    Ok((candidate.specialization, key))
                });
                match candidate {
                    Ok((spec, key)) => variants
                        .entry(*key)
                        .or_insert_with(|| Variant {
                            original,
                            spec: spec.clone(),
                            profiles: Vec::new(),
                        })
                        .profiles
                        .push(index),
                    Err(detail) => result.skip(index, Some(original), detail),
                }
            }
            for (identity, variant) in variants {
                groups
                    .entry(identity)
                    .or_insert_with(|| Job {
                        identity,
                        variants: Vec::new(),
                    })
                    .variants
                    .push(variant);
            }
        }
        result.jobs = groups.into_values().collect();
        eprintln!(
            "nvn: asset vertex inventory profiles={} canonical_candidates={} skipped={} issues={}; declared candidates, not selected draws",
            result.profiles.len(),
            result.jobs.len(),
            result.skipped.len(),
            result.issues.len()
        );
        Ok(result)
    }

    fn skip(&mut self, profile: usize, source: Option<[u8; 32]>, detail: &str) {
        self.skipped.push(format!(
            "{{\"profile\":{profile},\"source\":{},\"detail\":{}}}",
            source
                .as_ref()
                .map_or_else(|| "null".into(), |s| string(&hex(s))),
            string(detail)
        ));
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn metadata(&self) -> String {
        let strings = |values: &[String]| {
            values
                .iter()
                .map(|s| string(s))
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            "{{\"inventory_sha256\":{},\"selection\":\"declared-candidates-not-selected\",\"declarations\":[{}],\"profiles\":[{}],\"issues\":[{}],\"skipped\":[{}]}}",
            self.identity
                .as_ref()
                .map_or_else(|| "null".into(), |s| string(&hex(s))),
            self.declarations.join(","),
            self.profiles.join(","),
            strings(&self.issues),
            self.skipped.join(",")
        )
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
        work: &str,
        optimize: u8,
        receipts: &mut dyn Write,
    ) -> Result<Stats, Error> {
        let mut stats = Stats::default();
        let workers = self.compile(root, assigned, target, compiler, |event| {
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
                root,
                work,
                target,
                optimize,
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
        output.extend_from_slice(b"NVN-ASSET-VERTEX-CANDIDATES-1");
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
        mut consume: impl FnMut(Event) -> Result<(), Error>,
    ) -> Result<Vec<n::Compiler>, Error> {
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(12)
            .min(assigned.len());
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
            for event in rx {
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

fn profile_json(profile: &VertexProfile) -> String {
    let strings = |values: &[String]| {
        values
            .iter()
            .map(|s| string(s))
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "{{\"asset\":{},\"shader_archive\":{},\"shader_model\":{},\"selection\":\"declared-candidates-not-selected\",\"declaration\":{},\"inputs\":[{}],\"issues\":[{}],\"slot_issues\":[{}]}}",
        string(&profile.asset),
        string(&profile.shader_archive),
        string(&profile.shader_model),
        profile
            .declaration
            .map_or_else(|| "null".into(), |i| i.to_string()),
        profile
            .inputs
            .iter()
            .map(|i| format!(
                "{{\"name\":{},\"location\":{},\"components\":{},\"scalar\":{}}}",
                string(&i.name),
                i.location,
                i.components,
                string(&format!("{:?}", i.scalar))
            ))
            .collect::<Vec<_>>()
            .join(","),
        strings(&profile.issues),
        strings(&profile.slot_issues)
    )
}
