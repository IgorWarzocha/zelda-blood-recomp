//! Prepare ordinary GPL stage data, never device-lifetime handles.
use super::*;
use n::CanonicalSampledDomain::{self, Float, FloatAndUint2D};
use shader_prep::{ArchivePair, ArchiveStageReport, CpuPreparationTarget};

#[derive(Clone, Copy)]
enum Job {
    Independent([u8; 32], Variant),
    Pair(ArchivePair),
}

#[derive(Clone, Copy, Debug)]
enum Variant {
    Original(CanonicalSampledDomain),
    GuardedConstants,
    SplitSampledSlots,
}

impl Job {
    fn identity(self) -> String {
        match self {
            Self::Independent(id, variant) => format!("source={} variant={variant:?}", hex(id)),
            Self::Pair(pair) => format!("task={} mesh={}", hex(pair.task), hex(pair.mesh)),
        }
    }
}

/// Offline archive prewarm ceiling for a single graphics GPL SPIR-V module.
/// Every real gameplay shader in the archive is <= 348k words; the only shaders
/// above 400k words are Nintendo's dev-only `tera_develop.sharcb` `bc_encode`
/// offline terrain encoders (584k-733k words), which blow up Mesa RADV/ACO to
/// >12 GiB RAM and >11 min compile time for a single unused shader.
const MAX_OFFLINE_GPL_SPIRV_WORDS: usize = 400_000;

#[derive(Default)]
struct Report {
    restored: usize,
    created: usize,
    deferred_oversized: usize,
    declined: usize,
    failed: usize,
}

use nvn::{StageLibrary, abi::FragmentShadingRateCombinerOpKHR as Op};
type RateResult = (Op, Result<StageLibrary, nvn::Error>);

impl Report {
    fn tally(&mut self, result: StageLibrary) {
        match result {
            StageLibrary::Cached => self.restored += 1,
            StageLibrary::Compiled => self.created += 1,
            StageLibrary::Skipped => self.declined += 1,
        }
    }
    fn complete(&self) -> bool {
        self.declined == 0 && self.failed == 0
    }
}

impl State {
    pub(in crate::graphics) fn prepare_archive_libraries(
        &self,
        device: &Device,
        root: &Path,
        target: CpuPreparationTarget,
        stages: &ArchiveStageReport,
        mut progress: impl FnMut(&'static str, usize, usize) -> Result<(), BootFault>,
    ) -> Result<bool, BootFault> {
        const LABEL: &str = "Preparing graphics stage libraries";
        let driver = device.pipeline_compiler();
        let caps = driver.caps();
        let roster = &stages.libraries;
        if !(caps.graphics_pipeline_library && caps.graphics_descriptor_heap)
            || !driver.has_graphics_stage_cache()
        {
            eprintln!(
                "nvn: archive driver GPL declined independent={} paired={}: no device-qualified persisted heap GPL",
                roster.candidates().len(),
                roster.paired_candidates().len(),
            );
            return Ok(false);
        }
        let mixed = stages.mixed_sampled_candidates();
        let guarded = stages.guarded_constants_candidates();
        let split = stages.split_sampled_slot_candidates();
        let jobs: Vec<_> = roster
            .candidates()
            .iter()
            .flat_map(|id| {
                let base = Job::Independent(*id, Variant::Original(Float));
                let mixed = mixed
                    .binary_search(id)
                    .ok()
                    .map(|_| Job::Independent(*id, Variant::Original(FloatAndUint2D)));
                let guarded = guarded
                    .binary_search(id)
                    .ok()
                    .map(|_| Job::Independent(*id, Variant::GuardedConstants));
                let split = split
                    .binary_search(id)
                    .ok()
                    .map(|_| Job::Independent(*id, Variant::SplitSampledSlots));
                std::iter::once(base)
                    .chain(mixed)
                    .chain(guarded)
                    .chain(split)
            })
            .chain(roster.paired_candidates().iter().copied().map(Job::Pair))
            .collect();
        let started = Instant::now();
        let device_local_before = device.local_memory_budget();
        let mut device_local_peak = device_local_before.map(|sample| sample[0]);
        let mut sampled = started;
        let rss_before = platform::memory::memory_pressure().and_then(|p| p.rss_bytes);
        let mut template = n::Compiler::default();
        template.set_directory(root);
        let workers = startup_workers(jobs.len());
        let mut reports = [Report::default(), Report::default()];
        let mut rates: [Report; 3] = std::array::from_fn(|_| Report::default());
        let mut done = 0;
        progress(LABEL, 0, jobs.len())?;
        drive_startup(
            &jobs,
            || template.fork_worker(),
            |compiler, &job, cancel| {
                use nvn::StageLibrary::Skipped;
                let mut pair_or_solo = Vec::with_capacity(2);
                let mut layout = Vec::new();
                let mut add = |source: &n::Source, variant| {
                    let spec = match variant {
                        Variant::Original(domain) => target.original_domain(source, domain),
                        Variant::GuardedConstants => target.original_guarded_constants(source),
                        Variant::SplitSampledSlots => target.original_split_sampled_slots(source),
                    }
                    .map_err(fault)?
                    .ok_or_else(|| fault("checked GPL candidate lost its executable domain"))?;
                    if !spec.images.is_empty() && !caps.null_descriptor {
                        return Ok::<_, BootFault>(false);
                    }
                    let artifact = compiler
                        .load_prepared(source, &spec)
                        .map_err(fault)?
                        .ok_or_else(|| fault("checked GPL candidate lost its CPU product"))?;
                    graphics::qualify(&artifact, caps)?;
                    layout.extend_from_slice(&stage_layout(artifact.stage, &spec));
                    pair_or_solo.push(artifact);
                    Ok(true)
                };
                let compatible = match job {
                    Job::Independent(id, variant) => {
                        let source = n::Source::load_original(root, &id).map_err(fault)?;
                        add(&source, variant)?
                    }
                    Job::Pair(pair) if caps.task_shader && caps.mesh_shader => {
                        let (task, mesh) = pair.load(root).map_err(fault)?;
                        add(&task, Variant::Original(Float))?
                            && add(&mesh, Variant::Original(Float))?
                    }
                    Job::Pair(_) => false,
                };
                if !compatible {
                    return Ok((Some(Skipped), Vec::<RateResult>::new()));
                }
                let schema = BindingLayout::graphics_schema(&layout, caps);
                let stages: Vec<_> = pair_or_solo
                    .iter()
                    .map(|artifact| device_stage(artifact, caps))
                    .collect();
                let total_words: usize = stages.iter().map(|stage| stage.spirv.len()).sum();
                if total_words > MAX_OFFLINE_GPL_SPIRV_WORDS {
                    eprintln!(
                        "nvn: archive driver GPL deferred oversized {} words={total_words} (limit={MAX_OFFLINE_GPL_SPIRV_WORDS}); live compilation remains available if ever drawn",
                        job.identity(),
                    );
                    return Ok((None, Vec::new()));
                }
                let rate_ops: Vec<Op> = if let Job::Independent(..) = job
                    && let [artifact] = pair_or_solo.as_slice()
                    && artifact.interface.writes_shading_rate
                    && let Some(caps) = &caps.fragment_rates
                {
                    let selector = super::super::rate_selector(artifact);
                    nvn::graphics::rate_palette::attachment_combiners(
                        selector,
                        caps.nontrivial_combiners,
                    )
                    .to_vec()
                } else {
                    Vec::new()
                };
                // Fast lock-free disk-cache probe before entering memory admission:
                // already-cached stages allocate negligible RAM and bypass cohort waits.
                if let Ok(Some(base)) = driver.probe_graphics_stage_cache(&stages, &schema, None) {
                    if base == Skipped || rate_ops.is_empty() {
                        return Ok((Some(base), Vec::new()));
                    }
                    let mut cached_rates = Vec::with_capacity(rate_ops.len());
                    let mut all_rates_cached = true;
                    for &op in &rate_ops {
                        match driver.probe_graphics_stage_cache(&stages, &schema, Some(op)) {
                            Ok(Some(hit)) => cached_rates.push((op, Ok(hit))),
                            _ => {
                                all_rates_cached = false;
                                break;
                            }
                        }
                    }
                    if all_rates_cached {
                        return Ok((Some(base), cached_rates));
                    }
                }
                let mut request = DriverAdmissionRequest::for_pipeline(
                    total_words,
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
                        DriverAdmission::Waiting(_) => return Ok((Some(Skipped), Vec::new())),
                    }
                };
                let create = |op| driver.prepare_graphics_stage_cache(&stages, &schema, op);
                let result = create(None).map(|base| {
                    let mut active = Vec::new();
                    if base != Skipped {
                        for &op in &rate_ops {
                            active.push((op, create(Some(op))));
                        }
                    }
                    (Some(base), active)
                });
                permit.driver_completed();
                result.map_err(fault)
            },
            |result| {
                if sampled.elapsed().as_millis() >= 50
                    && let Some([usage, _]) = device.local_memory_budget()
                {
                    device_local_peak = device_local_peak.max(Some(usage));
                    sampled = Instant::now();
                }
                if let Some((index, result)) = result {
                    let job = jobs[index];
                    let report = &mut reports[usize::from(matches!(job, Job::Pair(_)))];
                    done += 1;
                    match result {
                        Ok((None, _)) => {
                            report.deferred_oversized += 1;
                        }
                        Ok((Some(base), active)) => {
                            report.tally(base);
                            for (op, result) in active {
                                let rate = &mut rates[match op {
                                    Op::REPLACE => 0,
                                    Op::MIN => 1,
                                    Op::MAX => 2,
                                    _ => unreachable!("checked attachment combiner"),
                                }];
                                if rate.restored + rate.created + rate.declined + rate.failed < 8 {
                                    eprintln!(
                                        "nvn: archive driver GPL rate {} op={op:?} result={result:?}",
                                        job.identity()
                                    );
                                }
                                match result {
                                    Ok(stage) => rate.tally(stage),
                                    Err(_) => rate.failed += 1,
                                }
                            }
                        }
                        Err(error) => {
                            report.failed += 1;
                            if report.failed <= 12 {
                                eprintln!(
                                    "nvn: archive driver GPL unavailable {}: {error}",
                                    job.identity()
                                );
                            }
                        }
                    }
                }
                progress(LABEL, done, jobs.len())
            },
        )?;
        let all_graphics = stages.sources - stages.compute_sources;
        let base = roster.candidates().len();
        let pairs = roster.paired_candidates().len();
        let guarded = jobs
            .iter()
            .filter(|job| matches!(job, Job::Independent(_, Variant::GuardedConstants)))
            .count();
        let split = jobs
            .iter()
            .filter(|job| matches!(job, Job::Independent(_, Variant::SplitSampledSlots)))
            .count();
        let [report, pair_report] = reports;
        let rss_after = platform::memory::memory_pressure().and_then(|p| p.rss_bytes);
        let device_local_after = device.local_memory_budget();
        device_local_peak = device_local_peak.max(device_local_after.map(|sample| sample[0]));
        eprintln!(
            "nvn: archive driver GPL sources={all_graphics} base={base} mixed={} guarded_constants={guarded} split_sampled_slots={split} \
             coupled_sources={} independent_rate_exporters={} noncanonical_vertex={} unready={} \
             cache_only_accepted={} created={} deferred_oversized={} declined={} failed={} elapsed_ms={} \
             paired_declared={} paired_distinct_task={} paired_candidates={pairs} \
             paired_cache_only_accepted={} paired_created={} paired_declined={} paired_failed={} \
             device_local_before={device_local_before:?} device_local_after={device_local_after:?} \
             device_local_sampled_peak={device_local_peak:?} \
             rss_before={rss_before:?} rss_after={rss_after:?} installed_handles=0 \
             scope=stage-and-pair not_executable_coverage=true",
            jobs.len() - base - pairs - guarded - split,
            roster.coupled,
            roster.exports_rate,
            roster.noncanonical_vertex,
            all_graphics - base - roster.coupled - roster.noncanonical_vertex,
            report.restored,
            report.created,
            report.deferred_oversized,
            report.declined,
            report.failed,
            started.elapsed().as_millis(),
            roster.declared_pairs,
            roster.declared_pair_tasks,
            pair_report.restored,
            pair_report.created,
            pair_report.declined,
            pair_report.failed,
        );
        for (op, rate) in [Op::REPLACE, Op::MIN, Op::MAX].into_iter().zip(&rates) {
            eprintln!(
                "nvn: archive driver GPL rate op={op:?} cache_only_accepted={} created={} \
                 declined={} failed={} nontrivial_supported={} attachment_operands_unqualified=true",
                rate.restored,
                rate.created,
                rate.declined,
                rate.failed,
                driver
                    .caps()
                    .fragment_rates
                    .as_ref()
                    .is_some_and(|caps| caps.nontrivial_combiners),
            );
        }
        Ok(report.complete() && pair_report.complete() && rates.iter().all(Report::complete))
    }
}
