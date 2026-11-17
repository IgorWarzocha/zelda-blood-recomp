//! Fair, finite CPU preparation of one projected interface per retained constructor.
use super::image_candidates::{self, Batch, Job, Progress, hex, rejection};
use super::*;
use std::collections::BTreeMap;

const POLICY: &[u8] = b"NVN-RETAINED-IMAGE-PROJECTION-1";
const PRODUCT_LIMIT: usize = 128;
const BUDGET: Duration = Duration::from_secs(30);

pub(super) struct Input {
    subgroup: u32,
    sampled_capacity: u32,
    retained_groups: Vec<usize>,
}

impl Input {
    pub(super) fn specialization(
        &self,
        root: &Path,
        prior: [u8; 32],
        source: &n::Source,
        target: CpuPreparationTarget,
    ) -> Result<n::Specialization, String> {
        let request = n::GraphicsRequest::load(root, prior)?;
        if request.load_source(root)?.identity() != source.identity() {
            return Err("image projection source changed".into());
        }
        let stage = source.info().map_err(|error| error.to_string())?.stage;
        let mut spec = request.for_device(
            self.subgroup,
            target.dynamic_texture_offsets,
            target.cooperative_matrix,
            target.preserved_float16,
            target.denorm_flush_32,
        );
        native_shader::images::graphics_image_counts(stage, &mut spec, self.sampled_capacity);
        let projection = n::image_preparation_projection(source, &spec)
            .map_err(|error| format!("image projection changed: {error:?}"))?
            .ok_or("image projection no longer reduces its retained interface")?;
        if projection.retained_groups != self.retained_groups {
            return Err("image projection retained groups changed".into());
        }
        Ok(projection.candidate.specialization)
    }
}

struct Constructor {
    prior: [u8; 32],
    input: Input,
}

#[derive(Default)]
struct State {
    examined: usize,
    eligible: usize,
    unchanged: usize,
    rejected: BTreeMap<&'static str, usize>,
    sources: BTreeMap<[u8; 32], BTreeMap<[u8; 32], Constructor>>,
}

#[derive(Default)]
pub(super) struct Catalog(Mutex<State>);

impl Catalog {
    pub(super) fn consider(
        &self,
        prior: [u8; 32],
        source: &n::Source,
        spec: &n::Specialization,
        sampled_capacity: u32,
    ) {
        let projection = n::image_preparation_projection(source, spec);
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        state.examined += 1;
        let projection = match projection {
            Ok(Some(projection)) => projection,
            Ok(None) => {
                state.unchanged += 1;
                return;
            }
            Err(error) => {
                *state.rejected.entry(rejection(&error)).or_default() += 1;
                return;
            }
        };
        state.eligible += 1;
        let constructors = state.sources.entry(source.identity()).or_default();
        let identity = projection.candidate.identity;
        if constructors
            .get(&identity)
            .is_none_or(|old| prior < old.prior)
        {
            // Retain only metadata. Each selected worker reconstructs its exact
            // specialization from the authenticated request and device facts.
            constructors.insert(
                identity,
                Constructor {
                    prior,
                    input: Input {
                        subgroup: spec.subgroup_size,
                        sampled_capacity,
                        retained_groups: projection.retained_groups,
                    },
                },
            );
        }
    }

    fn jobs(self) -> Batch {
        let state = self
            .0
            .into_inner()
            .unwrap_or_else(|error| error.into_inner());
        let sources = state.sources.len();
        let mut queues: Vec<_> = state
            .sources
            .into_iter()
            .map(|(source, interfaces)| {
                let mut interfaces: Vec<_> = interfaces.into_iter().collect();
                interfaces.sort_by_key(|(identity, constructor)| (constructor.prior, *identity));
                (source, interfaces.into_iter())
            })
            .collect();
        let mut bytes = POLICY.to_vec();
        let mut jobs = Vec::new();
        let (mut generated, mut interface_rank) = (0, 0);
        loop {
            interface_rank += 1;
            let mut any = false;
            for (source_index, (source, interfaces)) in queues.iter_mut().enumerate() {
                let Some((identity, constructor)) = interfaces.next() else {
                    continue;
                };
                any = true;
                generated += 1;
                bytes.extend_from_slice(source);
                bytes.extend_from_slice(&constructor.prior);
                bytes.extend_from_slice(&identity);
                let selected = jobs.len() < PRODUCT_LIMIT;
                eprintln!(
                    "nvn: image projection hypothesis source={} prior={} canonical={} rank={generated} source_rank={} interface_rank={interface_rank} retained_groups={:?} selected={selected} generated=true compiled=false installed=false",
                    hex(source),
                    hex(&constructor.prior),
                    hex(&identity),
                    source_index + 1,
                    constructor.input.retained_groups,
                );
                if selected {
                    jobs.push(Job {
                        rank: generated,
                        source: *source,
                        prior: constructor.prior,
                        identity,
                        input: image_candidates::Input::Projection(constructor.input),
                    });
                }
            }
            if !any {
                break;
            }
        }
        let work = hex(&n::preparation_digest(&bytes));
        let quota_declined = generated - jobs.len();
        eprintln!(
            "nvn: image projection inventory policy=retained-image-projection-1 work={work} examined={} eligible_requests={} sources={sources} generated={generated} selected={} quota_declined={quota_declined} product_limit={PRODUCT_LIMIT} unchanged={} rejected={:?}; first interface of every source precedes additional interfaces, independent of other candidate families",
            state.examined,
            state.eligible,
            jobs.len(),
            state.unchanged,
            state.rejected,
        );
        Batch {
            label: "image projection",
            work,
            jobs,
            generated,
            quota_declined,
            budget: Some(BUDGET),
        }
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
        image_candidates::prepare(
            self.jobs(),
            root,
            target,
            template,
            cancel,
            progress,
            workers,
        )
    }
}
