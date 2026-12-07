//! Create only standalone compute kernels with a source-complete executable ABI.
use super::*;

#[derive(Default)]
pub(in crate::graphics) struct ArchiveCompute {
    pub cache_hits: usize,
    pub created: usize,
    pub shared: usize,
    pub declined: usize,
    pub failed: usize,
    pub elapsed_ms: u128,
}

enum Job {
    Ready(Arc<n::Artifact>, Arc<[BindingLayout]>, Pipeline, bool),
    Shared(([u8; 32], Arc<[BindingLayout]>)),
    Declined(&'static str),
}

impl State {
    pub(in crate::graphics) fn prepare_archive_compute(
        &self,
        device: &Device,
        root: &Path,
        sources: &[[u8; 32]],
        mut progress: impl FnMut(&'static str, usize, usize) -> Result<(), BootFault>,
    ) -> Result<ArchiveCompute, BootFault> {
        const LABEL: &str = "Preparing source-owned compute pipelines";
        let started = Instant::now();
        let driver = device.pipeline_compiler();
        let caps = ShaderCaps::from(driver.caps());
        let alignment = banks::ExecutableBankPolicy::binding_alignment(driver.caps());
        let workers = startup_workers(sources.len());
        let mut template = n::Compiler::default();
        template.set_directory(root);
        // Descriptor-free and source-owned heap jobs use the same ordinary
        // compute BDA roots. Share only the complete driver schema.
        let claimed = Mutex::new(HashMap::new());
        let mut shared = Vec::new();
        let mut report = ArchiveCompute::default();
        let mut done = 0;
        progress(LABEL, 0, sources.len())?;
        eprintln!(
            "nvn: archive driver compute PREPARING candidates={}",
            sources.len()
        );
        drive_startup(
            sources,
            || template.fork_worker(),
            |compiler, key, cancel| -> Result<Job, BootFault> {
                let source = n::Source::load_original(root, key).map_err(fault)?;
                let analysis = source.analysis().map_err(fault)?;
                if analysis.program.stage != n::Stage::Compute
                    || analysis.program.driver.kind != n::DriverKind::Compute
                {
                    return Ok(Job::Declined(
                        "source does not own an independent NVN compute ABI",
                    ));
                }
                if (!driver.caps().graphics_descriptor_heap
                    || !driver.caps().null_descriptor
                    || caps.sampled_limit == 0)
                    && analysis.needs_sampled_descriptors()
                {
                    return Ok(Job::Declined("device lacks canonical sampled compute heap"));
                }
                // The actual compute queue does not bind guest user CBUF extents.
                // Its indirect launch changes C0 bytes 4..16 in private storage,
                // which the shared bank policy leaves read-only at the consumer.
                let spec = n::archive_shader_base(&analysis, caps.sampled_limit).map_err(fault)?;
                if spec.qualified_constant_banks != 0
                    && (alignment < 4 || !alignment.is_multiple_of(4))
                {
                    return Ok(Job::Declined(
                        "device can't qualify source constant-bank alignment",
                    ));
                }
                let spec = caps.specialize(&source, spec)?;
                let artifact = compiler
                    .load_prepared(&source, &spec)
                    .map_err(fault)?
                    .ok_or_else(|| fault("checked archive compute artifact no longer available"))?;
                graphics::qualify(&artifact, driver.caps())?;
                let layout = BindingLayout::compute_schema(
                    &stage_layout(artifact.stage, &spec),
                    driver.caps(),
                );
                // Live counts are positive; a zero runtime count is issued
                // only by the compute heap schema. Fixed rows keep count one.
                // A storage-only source uses the ordinary exact set ABI, not
                // a runtime directory. Each used C0 slot owns one binding.
                let fixed_storage = !spec.images.is_empty()
                    && spec
                        .images
                        .iter()
                        .all(|b| b.kind == n::ImageKind::Storage && b.format == 0 && b.count == 1)
                    && n::CanonicalSampledLayout::validates(&analysis, &spec);
                if !layout.is_empty()
                    && !layout.iter().any(|row| row.runtime && row.count == 0)
                    && !fixed_storage
                {
                    return Ok(Job::Declined(
                        "ordinary executable requires invocation-specific descriptor layouts",
                    ));
                }
                let fingerprint = artifact.fingerprint;
                let product = (fingerprint, layout.clone());
                {
                    let mut claimed = claimed.lock().map_err(fault)?;
                    match claimed.entry(product) {
                        std::collections::hash_map::Entry::Occupied(_) => {
                            return Ok(Job::Shared((fingerprint, layout)));
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(false);
                        }
                    }
                }
                let stage = device_stage(&artifact, driver.caps());
                let result = match driver
                    .try_cached_compute_artifact(&stage, &layout, &artifact.fingerprint)
                    .map_err(fault)?
                {
                    Some(pipeline) => Install::Created {
                        pipeline,
                        cache_only: true,
                    },
                    None => install_compute(&driver, &artifact, &layout, workers, cancel, true)?,
                };
                match result {
                    Install::Created {
                        pipeline,
                        cache_only,
                    } => Ok(Job::Ready(artifact, layout, pipeline, cache_only)),
                    Install::Waiting(wait) => {
                        Err(fault(format!("driver admission deferred: {wait:?}")))
                    }
                }
            },
            |result| {
                if let Some((index, result)) = result {
                    done += 1;
                    match result {
                        Ok(Job::Ready(artifact, layout, pipeline, cache_only)) => {
                            claimed
                                .lock()
                                .map_err(fault)?
                                .insert((artifact.fingerprint, layout.clone()), true);
                            self.stable.publish_compute(
                                artifact.fingerprint,
                                layout,
                                pipeline,
                                true,
                            );
                            report.cache_hits += usize::from(cache_only);
                            report.created += usize::from(!cache_only);
                        }
                        Ok(Job::Shared(product)) => shared.push(product),
                        Ok(Job::Declined(reason)) => {
                            report.declined += 1;
                            if report.declined <= 8 {
                                eprintln!(
                                    "native.startup archive compute declined source={}: {reason}",
                                    hex(sources[index])
                                );
                            }
                        }
                        Err(error) => {
                            report.failed += 1;
                            if report.failed <= 12 {
                                eprintln!(
                                    "native.startup archive compute unavailable source={}: {error}",
                                    hex(sources[index])
                                );
                            }
                        }
                    }
                }
                progress(LABEL, done, sources.len())
            },
        )?;
        let claimed = claimed.into_inner().map_err(fault)?;
        for product in shared {
            if claimed.get(&product).copied() == Some(true) {
                report.shared += 1;
            } else {
                report.failed += 1;
            }
        }
        report.elapsed_ms = started.elapsed().as_millis();
        Ok(report)
    }
}
