//! Provider-qualified input groups bound planning by distinct declarations and
//! input shapes, rather than the material × source Cartesian expansion.
use super::*;
use shader::archive::vertex_profiles::{Inventory, VertexProfile};
use std::sync::Arc;

pub(super) struct InputGroup {
    pub representative: usize,
    pub members: Vec<usize>,
    pub sources: Arc<Vec<[u8; 32]>>,
    pub inputs: Vec<n::AssetVertexInput>,
    pub signature: Vec<u8>,
}

pub(super) fn input_groups(profiles: &[VertexProfile]) -> (Vec<InputGroup>, Vec<usize>) {
    let mut groups: Vec<InputGroup> = Vec::new();
    let mut ids = BTreeMap::new();
    let mut memberships = Vec::with_capacity(profiles.len());
    for (index, profile) in profiles.iter().enumerate() {
        let inputs: Vec<_> = profile
            .inputs
            .iter()
            .map(|input| n::AssetVertexInput {
                location: input.location,
                components: input.components,
                scalar: input.scalar,
            })
            .collect();
        // The compile signature excludes diagnostic attribute names. The group
        // key retains them and both issue classes, plus exact provider ownership.
        let signature = inputs
            .iter()
            .flat_map(|i| {
                let mut bytes = i.location.to_le_bytes().to_vec();
                bytes.extend_from_slice(&[i.components, i.scalar as u8]);
                bytes
            })
            .collect::<Vec<_>>();
        let key = (
            profile.declaration,
            Arc::as_ptr(&profile.sources) as usize,
            format!("{:?}", profile.inputs),
            profile.issues.clone(),
            profile.slot_issues.clone(),
        );
        let group = *ids.entry(key).or_insert_with(|| {
            let id = groups.len();
            groups.push(InputGroup {
                representative: index,
                members: Vec::new(),
                sources: Arc::clone(&profile.sources),
                inputs,
                signature,
            });
            id
        });
        groups[group].members.push(index);
        memberships.push(group);
    }
    (groups, memberships)
}

impl Candidates {
    /// At most one artifact per nominated original and companion kind; the
    /// ordinary candidate compiler never grants live resource membership.
    pub(in crate::stream) fn append_originals(
        &mut self,
        root: &Path,
        originals: &[[u8; 32]],
        target: CpuPreparationTarget,
        kind: OriginalVariant,
        mut progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let total = originals.len();
        if total == 0 {
            return progress(0, 0);
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .clamp(1, 32)
            .min(total);
        let next = AtomicUsize::new(0);
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<(usize, Result<Option<Job>, Error>)>(workers * 4);
        let mut slots: Vec<Option<Job>> = (0..total).map(|_| None).collect();
        let mut first_error: Option<(usize, Error)> = None;
        let mut cancel_error: Option<Error> = None;
        let mut done = 0usize;
        progress(0, total)?;
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let tx = tx.clone();
                let (next, cancel) = (&next, &cancel);
                handles.push(scope.spawn(move || {
                    while !cancel.load(Ordering::Acquire) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&original) = originals.get(index) else {
                            break;
                        };
                        let outcome = (|| -> Result<Option<Job>, Error> {
                            let source = n::Source::load_original(root, &original)?;
                            let spec = match kind {
                                OriginalVariant::MixedSampled => Some(
                                    target
                                        .original_domain(
                                            &source,
                                            n::CanonicalSampledDomain::FloatAndUint2D,
                                        )?
                                        .ok_or("nominated archive stage has no mixed sampled domain")?,
                                ),
                                OriginalVariant::GuardedConstants => {
                                    target.original_guarded_constants(&source)?
                                }
                                OriginalVariant::SplitSampledSlots => {
                                    target.original_split_sampled_slots(&source)?
                                }
                            };
                            let Some(spec) = spec else {
                                return Ok(None);
                            };
                            if !spec.images.is_empty() && !spec.runtime_sampled_images {
                                return Ok(None);
                            }
                            let identity = n::compilation_identity(&source, &spec)
                                .map_err(|e| e.to_string())?;
                            Ok(Some(Job {
                                identity,
                                variants: vec![Variant {
                                    original,
                                    spec,
                                    profiles: Vec::new(),
                                }],
                                original_variant: Some(kind),
                            }))
                        })();
                        if outcome.is_err() {
                            cancel.store(true, Ordering::Release);
                        }
                        if tx.send((index, outcome)).is_err() {
                            break;
                        }
                    }
                }));
            }
            drop(tx);
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok((index, Ok(job))) => {
                        slots[index] = job;
                        done += 1;
                        if done % 32 == 0 && cancel_error.is_none() {
                            if let Err(error) = progress(done, total) {
                                cancel.store(true, Ordering::Release);
                                cancel_error = Some(error);
                            }
                        }
                    }
                    Ok((index, Err(error))) => {
                        cancel.store(true, Ordering::Release);
                        if first_error
                            .as_ref()
                            .is_none_or(|(prev, _)| index < *prev)
                        {
                            first_error = Some((index, error));
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if cancel_error.is_none() {
                            if let Err(error) = progress(done, total) {
                                cancel.store(true, Ordering::Release);
                                cancel_error = Some(error);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            for handle in handles {
                if handle.join().is_err() && cancel_error.is_none() {
                    cancel_error = Some(super::super::stream::failure(
                        "original variant planner worker panicked",
                    ));
                }
            }
        });
        if let Some(error) = cancel_error {
            return Err(error);
        }
        if let Some((_, error)) = first_error {
            return Err(error);
        }
        self.jobs.extend(slots.into_iter().flatten());
        progress(total, total)
    }

    pub fn new(
        root: &Path,
        inventory: Option<Inventory>,
        target: CpuPreparationTarget,
        device: Option<graphics::Device>,
        mut progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let Some(inventory) = inventory else {
            return Ok(Self::default());
        };
        let (input_groups, memberships) = input_groups(&inventory.profiles);
        let mut result = Self {
            identity: Some(inventory.identity),
            metadata: metadata::Metadata::new(&inventory, &input_groups, &memberships),
            ..Self::default()
        };
        let mut sources: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
        for (id, group) in input_groups.iter().enumerate() {
            let profile = &inventory.profiles[group.representative];
            if !profile.issues.is_empty() || group.sources.is_empty() {
                result.metadata.skip(
                    None,
                    &[id],
                    "profile",
                    "missing or invalid source-linked asset profile",
                );
                continue;
            }
            for original in group.sources.iter() {
                sources.entry(*original).or_default().push(id);
            }
        }
        let work: Vec<([u8; 32], Vec<usize>)> = sources.into_iter().collect();
        let total = work.len();
        result.metadata.counts.unique_sources = total;
        result.metadata.counts.source_group_pairs = work.iter().map(|(_, g)| g.len()).sum();

        enum Planned {
            LoadError(String),
            AnalysisError(String),
            Analyzed {
                input_analyses: usize,
                rejected_input_signatures: usize,
                admitted: Vec<usize>,
                variants: BTreeMap<[u8; 32], Variant>,
                rejections: BTreeMap<String, Vec<usize>>,
            },
        }

        let mut slots: Vec<Option<Planned>> = (0..total).map(|_| None).collect();
        if total > 0 {
            let workers = std::thread::available_parallelism()
                .map_or(1, usize::from)
                .clamp(1, 32)
                .min(total);
            let next = AtomicUsize::new(0);
            let cancel = AtomicBool::new(false);
            let (tx, rx) = mpsc::sync_channel::<(usize, Planned)>(workers * 4);
            let mut cancel_error: Option<Error> = None;
            let mut done = 0usize;
            progress(0, total)?;
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for _ in 0..workers {
                    let tx = tx.clone();
                    let (work, input_groups, next, cancel) = (&work, &input_groups, &next, &cancel);
                    handles.push(scope.spawn(move || {
                        while !cancel.load(Ordering::Acquire) {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some((original, groups)) = work.get(index) else {
                                break;
                            };
                            let original = *original;
                            let planned = match n::Source::load_original(root, &original) {
                                Err(error) => Planned::LoadError(error),
                                Ok(source) => match n::AssetVertexSource::new(&source) {
                                    Err(error) => Planned::AnalysisError(error.to_string()),
                                    Ok(prepared) => {
                                        let mut signatures: BTreeMap<&[u8], Vec<usize>> =
                                            BTreeMap::new();
                                        for &id in groups {
                                            signatures
                                                .entry(&input_groups[id].signature)
                                                .or_default()
                                                .push(id);
                                        }
                                        let mut variants: BTreeMap<[u8; 32], Variant> =
                                            BTreeMap::new();
                                        let mut rejections: BTreeMap<String, Vec<usize>> =
                                            BTreeMap::new();
                                        let mut admitted = Vec::new();
                                        let mut common = None;
                                        let mut common_groups = Vec::new();
                                        let mut input_analyses = 0usize;
                                        let mut rejected_input_signatures = 0usize;
                                        let project = |types| -> Result<_, String> {
                                            let (widths, sampled_limit) = device
                                                .ok_or("missing execution-device vertex subgroup")?;
                                            let subgroup_size = widths[0];
                                            let spec = prepared
                                                .specialization(
                                                    types,
                                                    n::VertexDevice {
                                                        subgroup_size,
                                                        dynamic_texture_offsets: target
                                                            .dynamic_texture_offsets,
                                                        cooperative_matrix: target
                                                            .cooperative_matrix,
                                                        preserved_float16: target.preserved_float16,
                                                        shader_fma: target.shader_fma,
                                                        denorm_flush_32: target.denorm_flush_32,
                                                    },
                                                )
                                                .map_err(|e| e.to_string())?;
                                            if !spec.images.is_empty() && sampled_limit == 0 {
                                                return Err(
                                                    "image-using vertex candidate requires runtime sampled descriptor arrays"
                                                        .into(),
                                                );
                                            }
                                            let spec = target.project_native(
                                                &source,
                                                spec,
                                                subgroup_size,
                                                sampled_limit,
                                            )?;
                                            let key = n::compilation_identity(&source, &spec)
                                                .map_err(|e| e.to_string())?;
                                            Ok((spec, key))
                                        };
                                        for groups in signatures.into_values() {
                                            if cancel.load(Ordering::Acquire) {
                                                break;
                                            }
                                            let inputs = &input_groups[groups[0]].inputs;
                                            input_analyses += 1;
                                            let candidate = (|| -> Result<_, String> {
                                                let types = prepared
                                                    .check_inputs(inputs)
                                                    .map_err(|e| e.to_string())?;
                                                if target.canonical_vertex_inputs {
                                                    common
                                                        .get_or_insert_with(|| project([None; 32]))
                                                        .as_ref()
                                                        .map_err(Clone::clone)?;
                                                    Ok(None)
                                                } else {
                                                    project(types).map(Some)
                                                }
                                            })();
                                            match candidate {
                                                Ok(Some((spec, key))) => {
                                                    admitted.extend(&groups);
                                                    variants
                                                        .entry(key)
                                                        .or_insert_with(|| Variant {
                                                            original,
                                                            spec,
                                                            profiles: Vec::new(),
                                                        })
                                                        .profiles
                                                        .extend(groups);
                                                }
                                                Ok(None) => {
                                                    admitted.extend(&groups);
                                                    common_groups.extend(groups);
                                                }
                                                Err(detail) => {
                                                    rejected_input_signatures += 1;
                                                    rejections
                                                        .entry(detail)
                                                        .or_default()
                                                        .extend(groups);
                                                }
                                            }
                                        }
                                        if let Some(Ok((spec, key))) = common {
                                            variants.insert(
                                                key,
                                                Variant {
                                                    original,
                                                    spec,
                                                    profiles: common_groups,
                                                },
                                            );
                                        }
                                        Planned::Analyzed {
                                            input_analyses,
                                            rejected_input_signatures,
                                            admitted,
                                            variants,
                                            rejections,
                                        }
                                    }
                                },
                            };
                            if tx.send((index, planned)).is_err() {
                                break;
                            }
                        }
                    }));
                }
                drop(tx);
                loop {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok((index, planned)) => {
                            slots[index] = Some(planned);
                            done += 1;
                            if done % 32 == 0 && cancel_error.is_none() {
                                if let Err(error) = progress(done, total) {
                                    cancel.store(true, Ordering::Release);
                                    cancel_error = Some(error);
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if cancel_error.is_none() {
                                if let Err(error) = progress(done, total) {
                                    cancel.store(true, Ordering::Release);
                                    cancel_error = Some(error);
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                for handle in handles {
                    if handle.join().is_err() && cancel_error.is_none() {
                        cancel_error = Some(super::super::stream::failure(
                            "asset vertex planner worker panicked",
                        ));
                    }
                }
            });
            if let Some(error) = cancel_error {
                return Err(error);
            }
        }

        let mut jobs: BTreeMap<[u8; 32], Job> = BTreeMap::new();
        for ((original, groups), planned) in work.into_iter().zip(slots) {
            result.metadata.counts.source_loads += 1;
            match planned.expect("every planned source completed") {
                Planned::LoadError(error) => {
                    result
                        .metadata
                        .skip(Some(original), &groups, "source-load", &error);
                }
                Planned::AnalysisError(error) => {
                    result.metadata.counts.source_analyses += 1;
                    result
                        .metadata
                        .skip(Some(original), &groups, "source-analysis", &error);
                }
                Planned::Analyzed {
                    input_analyses,
                    rejected_input_signatures,
                    admitted,
                    variants,
                    rejections,
                } => {
                    result.metadata.counts.source_analyses += 1;
                    result.metadata.counts.input_analyses += input_analyses;
                    result.metadata.counts.rejected_input_signatures += rejected_input_signatures;
                    if !admitted.is_empty() {
                        result.metadata.admit(&admitted);
                    }
                    for (detail, groups) in rejections {
                        result
                            .metadata
                            .skip(Some(original), &groups, "input-analysis", &detail);
                    }
                    for (identity, variant) in variants {
                        jobs.entry(identity)
                            .or_insert_with(|| Job {
                                identity,
                                variants: Vec::new(),
                                original_variant: None,
                            })
                            .variants
                            .push(variant);
                    }
                }
            }
        }
        progress(total, total)?;
        result.jobs = jobs.into_values().collect();
        result.metadata.counts.canonical_candidates = result.jobs.len();
        eprintln!(
            "nvn: asset vertex inventory profiles={} input_groups={} source_group_pairs={} source_analyses={} input_analyses={} canonical_candidates={} shared_rejections={}; declared candidates, not selected draws",
            inventory.profiles.len(),
            input_groups.len(),
            result.metadata.counts.source_group_pairs,
            result.metadata.counts.source_analyses,
            result.metadata.counts.input_analyses,
            result.jobs.len(),
            result.metadata.rejections.len()
        );
        Ok(result)
    }
}
