//! Pure source planning owns immutable queued inputs, never resource authority.
use super::*;
use std::fmt;

#[derive(Clone)]
pub(in crate::graphics) struct Request {
    pub source: Arc<n::Source>,
    pub bindings: Arc<Bindings>,
    pub launch: Launch,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Key {
    source: usize,
    bindings: usize,
    launch: Launch,
}

impl Key {
    fn new(source: &Arc<n::Source>, bindings: &Arc<Bindings>, launch: Launch) -> Self {
        Self {
            source: Arc::as_ptr(source) as usize,
            bindings: Arc::as_ptr(bindings) as usize,
            launch,
        }
    }
}

#[derive(Clone)]
pub(super) struct Plan {
    pub analysis: Arc<n::Analysis>,
    pub banks: Banks,
    pub ubo_inputs: u32,
    pub tables: roots::indexed::Tables,
    pub words: Vec<Option<u32>>,
    pub windows: Vec<Window>,
    pub hints: Vec<Option<u64>>,
}

impl Plan {
    pub(super) fn new(
        request: &Request,
        analysis: Arc<n::Analysis>,
        program: n::ScalarProgram,
    ) -> Result<Self, BootFault> {
        let info = request.source.info().map_err(fault)?;
        let banks = Banks::new(info, &request.bindings, request.launch, &analysis.constants)?;
        let ubo_inputs = banks.ubo_inputs(info, analysis.global_access);
        let words = Descriptors::<CheckedView>::handle_words(
            &request.source,
            &analysis,
            &banks,
            request.launch,
            &program,
        );
        let windows = roots::windows(
            &analysis,
            &request.bindings,
            &banks,
            &request.source,
            request.launch,
            &program,
        );
        let tables =
            roots::indexed::plan(&analysis, &banks, &request.source, request.launch, &program);
        let hints = roots::hint_pointers(&analysis, &banks, &request.source, request.launch);
        Ok(Self {
            analysis,
            banks,
            ubo_inputs,
            tables,
            words,
            windows,
            hints,
        })
    }
}

struct Owned {
    // The input owners keep both pointer identities unrecyclable for this window.
    _request: Request,
    remaining: usize,
    result: Result<Plan, BootFault>,
}

#[derive(Default)]
pub(in crate::graphics) struct Plans {
    entries: HashMap<Key, Owned>,
}

impl Plans {
    pub(super) fn get(&mut self, input: &StageRequest<'_>) -> Option<Result<Plan, BootFault>> {
        let key = Key::new(input.source, input.bindings, input.launch);
        let entry = self.entries.get_mut(&key)?;
        if entry.remaining > 1 {
            entry.remaining -= 1;
            return Some(entry.result.clone());
        }
        // A guest-visible failure is consumed at its original ordered capture.
        // Unique plans move their arrays into the recipe without a second copy.
        self.entries.remove(&key).map(|entry| entry.result)
    }
}

#[derive(Default)]
pub(super) struct Counts {
    requested: u64,
    predicted_hits: u64,
    nominated: u64,
    duplicates: u64,
    local_batches: u64,
    local_jobs: u64,
    parallel_batches: u64,
    parallel_jobs: u64,
    pub used: u64,
    pub inline: u64,
}

impl fmt::Display for Counts {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "source_plan_requests={} source_plan_predicted_hits={} source_plan_jobs={} source_plan_duplicates={} source_plan_used={} source_plan_inline={} source_plan_local_batches={} source_plan_local_jobs={} source_plan_parallel_batches={} source_plan_parallel_jobs={}",
            self.requested,
            self.predicted_hits,
            self.nominated,
            self.duplicates,
            self.used,
            self.inline,
            self.local_batches,
            self.local_jobs,
            self.parallel_batches,
            self.parallel_jobs
        )
    }
}

impl Cache {
    pub(in crate::graphics::guest_shaders) fn plan_sources(
        &mut self,
        requests: Vec<Request>,
        records: &nvn::RecordingPool,
    ) -> Result<Plans, BootFault> {
        let mut nominated = HashMap::<Key, usize>::new();
        let mut jobs = Vec::new();
        let mut predictions = Vec::new();
        for request in requests {
            self.planning.requested += 1;
            let key = Key::new(&request.source, &request.bindings, request.launch);
            if let Some(count) = nominated.get_mut(&key) {
                *count += 1;
                self.planning.duplicates += 1;
                continue;
            }
            nominated.insert(key, 1);
            // This predicts only a scalar-key hit. It neither observes nor lends
            // descriptor/pointer authority; capture rechecks the complete recipe.
            let predicted = request.source.info().ok().is_some_and(|info| {
                self.entries[info.stage.native_index()]
                    .peek(key.source)
                    .is_some_and(|entries| {
                        entries.iter().any(|entry| {
                            entry.launch == request.launch
                                && entry.bindings_miss(&request.bindings, &mut 0).is_none()
                        })
                    })
            });
            if predicted {
                self.planning.predicted_hits += 1;
                // Nominations keep exact allocation identities alive until all
                // key lookups and jobs complete, including skipped predictions.
                predictions.push(request);
                continue;
            }
            self.planning.nominated += 1;
            let inputs = request.source.analysis().map_err(fault).map(|analysis| {
                let program = self.scalar_programs.get(&request.source, &analysis);
                (analysis, program)
            });
            jobs.push((key, request, inputs));
        }
        let prepare = move |(key, request, inputs): (
            Key,
            Request,
            Result<(Arc<n::Analysis>, n::ScalarProgram), BootFault>,
        )| {
            let result =
                inputs.and_then(|(analysis, program)| Plan::new(&request, analysis, program));
            (
                key,
                Owned {
                    _request: request,
                    remaining: nominated[&key],
                    result,
                },
            )
        };
        let completed = if jobs.len() < 8 {
            // One or a few source plans cannot amortise a worker handoff. Keep
            // their exact owned results without channels or nested job scopes.
            self.planning.local_batches += 1;
            self.planning.local_jobs += jobs.len() as u64;
            jobs.into_iter().map(prepare).collect()
        } else {
            self.planning.parallel_batches += 1;
            self.planning.parallel_jobs += jobs.len() as u64;
            records
                .map_owned("source_planning", jobs, 4, prepare)
                .map_err(fault)?
        };
        drop(predictions);
        Ok(Plans {
            entries: completed.into_iter().collect(),
        })
    }
}
