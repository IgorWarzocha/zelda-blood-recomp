//! Single-stage hypotheses from each retained draw's own typed image interface.
use super::*;
use std::{collections::BTreeMap, collections::VecDeque, path::PathBuf, sync::Arc};

const POLICY: &[u8] = b"NVN-RETAINED-IMAGE-PIPELINES-1";
pub(super) const SUBMISSION_LIMIT: usize = 256;

#[derive(Default)]
pub(super) struct Observed(Vec<(PathBuf, [u8; 32], Vec<[u8; 32]>)>);

impl Observed {
    pub fn record(&mut self, path: &Path, record: [u8; 32], requests: &[[u8; 32]]) {
        self.0.push((path.to_owned(), record, requests.to_vec()));
    }

    pub fn resolve(self, executor: &Executor, root: &Path) -> Result<Vec<Candidate>, Error> {
        // The caller has drained and joined exact observed driver work. Only
        // address-free links were retained while that required work was active.
        let started = std::time::Instant::now();
        let mut catalog = Catalog::default();
        for (path, record, requests) in self.0 {
            catalog.observe(executor, root, &path, record, &requests)?;
        }
        let candidates = catalog.candidates();
        eprintln!(
            "nvn: image pipeline projection metadata elapsed_ms={}; no driver hypotheses submitted during exact preparation",
            started.elapsed().as_millis()
        );
        Ok(candidates)
    }
}

pub(super) struct Stage {
    pub request: [u8; 32],
    pub source: [u8; 32],
    pub identity: [u8; 32],
    pub retained_groups: Vec<usize>,
}

pub(super) struct Candidate {
    pub path: PathBuf,
    pub record: [u8; 32],
    pub stage_index: usize,
    pub stage: Arc<Stage>,
    pub rank: usize,
    pub source_rank: usize,
    pub interface_rank: usize,
    pub state_rank: usize,
}

struct Interface {
    constructor: [u8; 32],
    targets: BTreeMap<([u8; 32], usize), Candidate>,
}

#[derive(Default)]
struct Catalog {
    stages: BTreeMap<[u8; 32], Option<Arc<Stage>>>,
    sources: BTreeMap<[u8; 32], BTreeMap<[u8; 32], Interface>>,
    records: usize,
    eligible: usize,
    unavailable: usize,
    unchanged: usize,
    rejected: BTreeMap<String, usize>,
}

impl Catalog {
    pub fn observe(
        &mut self,
        executor: &Executor,
        root: &Path,
        path: &Path,
        record: [u8; 32],
        requests: &[[u8; 32]],
    ) -> Result<(), Error> {
        self.records += 1;
        for (stage_index, request) in requests.iter().enumerate() {
            if !self.stages.contains_key(request) {
                let stage = self.project(executor, root, *request)?;
                self.stages.insert(*request, stage);
            }
            let Some(stage) = self.stages[request].clone() else {
                continue;
            };
            let interface = self
                .sources
                .entry(stage.source)
                .or_default()
                .entry(stage.identity)
                .or_insert_with(|| Interface {
                    constructor: *request,
                    targets: BTreeMap::new(),
                });
            interface.constructor = interface.constructor.min(*request);
            interface
                .targets
                .entry((record, stage_index))
                .or_insert(Candidate {
                    path: path.to_owned(),
                    record,
                    stage_index,
                    stage,
                    rank: 0,
                    source_rank: 0,
                    interface_rank: 0,
                    state_rank: 0,
                });
        }
        Ok(())
    }

    fn project(
        &mut self,
        executor: &Executor,
        root: &Path,
        request: [u8; 32],
    ) -> Result<Option<Arc<Stage>>, Error> {
        let Some((source, spec)) = executor.retained_stage_specialization(root, request)? else {
            self.unavailable += 1;
            return Ok(None);
        };
        let projection = match n::image_preparation_projection(&source, &spec) {
            Ok(Some(projection)) => projection,
            Ok(None) => {
                self.unchanged += 1;
                return Ok(None);
            }
            Err(error) => {
                let reason = match error {
                    n::ImagePreparationRejection::Source(_) => "Source".to_owned(),
                    n::ImagePreparationRejection::CanonicalIdentity(_) => {
                        "CanonicalIdentity".to_owned()
                    }
                    other => format!("{other:?}"),
                };
                *self.rejected.entry(reason).or_default() += 1;
                return Ok(None);
            }
        };
        self.eligible += 1;
        Ok(Some(Arc::new(Stage {
            request,
            source: source.identity(),
            identity: projection.candidate.identity,
            retained_groups: projection.retained_groups,
        })))
    }

    pub fn candidates(self) -> Vec<Candidate> {
        let source_count = self.sources.len();
        let interface_count: usize = self.sources.values().map(BTreeMap::len).sum();
        let mut queues: Vec<VecDeque<VecDeque<Candidate>>> = self
            .sources
            .into_values()
            .map(|interfaces| {
                let mut interfaces: Vec<_> = interfaces.into_iter().collect();
                interfaces.sort_by_key(|(key, interface)| (interface.constructor, *key));
                interfaces
                    .into_iter()
                    .enumerate()
                    .map(|(index, (_, interface))| {
                        interface
                            .targets
                            .into_values()
                            .enumerate()
                            .map(|(state, mut candidate)| {
                                candidate.interface_rank = index + 1;
                                candidate.state_rank = state + 1;
                                candidate
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        let mut candidates = Vec::new();
        let mut work = POLICY.to_vec();
        loop {
            let mut any = false;
            for (source_index, queue) in queues.iter_mut().enumerate() {
                let Some(mut interface) = queue.pop_front() else {
                    continue;
                };
                let mut candidate = interface.pop_front().expect("observed projection target");
                if !interface.is_empty() {
                    queue.push_back(interface);
                }
                any = true;
                candidate.rank = candidates.len() + 1;
                candidate.source_rank = source_index + 1;
                work.extend_from_slice(&candidate.stage.source);
                work.extend_from_slice(&candidate.stage.request);
                work.extend_from_slice(&candidate.stage.identity);
                work.extend_from_slice(&candidate.record);
                work.extend_from_slice(&(candidate.stage_index as u32).to_le_bytes());
                candidates.push(candidate);
            }
            if !any {
                break;
            }
        }
        eprintln!(
            "nvn: image pipeline projection inventory policy=retained-image-pipelines-1 work={} records={} examined_stage_requests={} eligible_stage_requests={} sources={source_count} interfaces={interface_count} generated={} unavailable={} unchanged={} rejected={:?} submission_limit={SUBMISSION_LIMIT}; first interface/state of every source precedes further alternatives, generated hypotheses are not checked products or installed owners",
            families::hex(&n::preparation_digest(&work)),
            self.records,
            self.stages.len(),
            self.eligible,
            candidates.len(),
            self.unavailable,
            self.unchanged,
            self.rejected,
        );
        candidates
    }
}
