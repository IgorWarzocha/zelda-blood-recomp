//! Prepare ordinary default-rate GPL stage data, never device-lifetime handles.
use super::*;
use shader_prep::{ArchiveStageReport, CpuPreparationTarget};

#[derive(Default)]
struct Report {
    restored: usize,
    created: usize,
    declined: usize,
    failed: usize,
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
        const LABEL: &str = "Preparing independent graphics pipeline libraries";
        let driver = device.pipeline_compiler();
        let caps = driver.caps();
        let roster = &stages.libraries;
        if !(caps.graphics_pipeline_library && caps.graphics_descriptor_heap)
            || !driver.has_graphics_stage_cache()
        {
            eprintln!(
                "nvn: archive driver GPL declined candidates={}: no device-qualified persisted heap GPL",
                roster.candidates().len(),
            );
            return Ok(false);
        }
        let mixed = stages.mixed_sampled_candidates();
        let jobs: Vec<_> = roster
            .candidates()
            .iter()
            .flat_map(|id| {
                use n::CanonicalSampledDomain::{Float, FloatAndUint2D};
                let base = (*id, Float);
                let optional = mixed.binary_search(id).ok().map(|_| (*id, FloatAndUint2D));
                std::iter::once(base).chain(optional)
            })
            .collect();
        let started = Instant::now();
        let device_local_before = device.local_memory_budget();
        let mut device_local_peak = device_local_before.map(|sample| sample[0]);
        let mut sampled = started;
        let rss_before = platform::memory::memory_pressure().and_then(|p| p.rss_bytes);
        let mut template = n::Compiler::default();
        template.set_directory(root);
        let workers = startup_workers(jobs.len());
        let mut report = Report::default();
        let mut done = 0;
        progress(LABEL, 0, jobs.len())?;
        drive_startup(
            &jobs,
            || template.fork_worker(),
            |compiler, &(id, domain), cancel| {
                use nvn::StageLibrary::Skipped;
                let source = n::Source::load_original(root, &id).map_err(fault)?;
                let spec = target
                    .original_domain(&source, domain)
                    .map_err(fault)?
                    .ok_or_else(|| fault("checked GPL candidate lost its sampled domain"))?;
                if !spec.images.is_empty() && !caps.null_descriptor {
                    return Ok(Skipped);
                }
                let artifact = compiler
                    .load_prepared(&source, &spec)
                    .map_err(fault)?
                    .ok_or_else(|| fault("checked GPL candidate lost its CPU product"))?;
                graphics::qualify(&artifact, caps)?;
                let layout = stage_layout(artifact.stage, &spec);
                let schema = BindingLayout::graphics_schema(&layout, caps);
                let stage = device_stage(&artifact, caps);
                let mut request = DriverAdmissionRequest::for_pipeline(
                    artifact.spirv.len(),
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
                        DriverAdmission::Waiting(_) => return Ok(Skipped),
                    }
                };
                let result = driver.prepare_graphics_stage_cache(&stage, &schema);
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
                    use nvn::StageLibrary::{Cached, Compiled, Skipped};
                    done += 1;
                    match result {
                        Ok(Cached) => report.restored += 1,
                        Ok(Compiled) => report.created += 1,
                        Ok(Skipped) => report.declined += 1,
                        Err(error) => {
                            report.failed += 1;
                            if report.failed <= 12 {
                                let (id, domain) = jobs[index];
                                eprintln!(
                                    "nvn: archive driver GPL unavailable source={} domain={domain:?}: {error}",
                                    hex(id)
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
        let rss_after = platform::memory::memory_pressure().and_then(|p| p.rss_bytes);
        let device_local_after = device.local_memory_budget();
        device_local_peak = device_local_peak.max(device_local_after.map(|sample| sample[0]));
        eprintln!(
            "nvn: archive driver GPL sources={all_graphics} base={base} mixed={} \
             coupled={} rate_export={} noncanonical_vertex={} unready={} \
             cache_only_accepted={} created={} declined={} failed={} elapsed_ms={} \
             device_local_before={device_local_before:?} device_local_after={device_local_after:?} \
             device_local_sampled_peak={device_local_peak:?} \
             rss_before={rss_before:?} rss_after={rss_after:?} installed_handles=0 \
             scope=independent-default-rate not_executable_coverage=true",
            jobs.len() - base,
            roster.coupled,
            roster.exports_rate,
            roster.noncanonical_vertex,
            all_graphics - base - roster.coupled - roster.exports_rate - roster.noncanonical_vertex,
            report.restored,
            report.created,
            report.declined,
            report.failed,
            started.elapsed().as_millis(),
        );
        Ok(report.declined == 0 && report.failed == 0)
    }
}
