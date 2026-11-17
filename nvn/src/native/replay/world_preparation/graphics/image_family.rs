//! Optional bounded image products, after every observed graphics request joins.
use super::image_candidates::{self, Batch, Input, Job, Progress, hex, rejection};
use super::*;
use std::collections::BTreeMap;

const POLICY: &[u8] = b"NVN-UNIFORM-D2-ARRAY-FAMILY-1";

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
                    rank: jobs.len() + 1,
                    source,
                    prior: family.prior,
                    identity: candidate.identity,
                    input: Input::Specialization(candidate.specialization),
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
        let generated = jobs.len();
        image_candidates::prepare(
            Batch {
                label: "image family",
                work,
                jobs,
                generated,
                quota_declined: 0,
                budget: None,
            },
            root,
            target,
            template,
            cancel,
            progress,
            workers,
        )
    }
}
