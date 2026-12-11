//! Reuse committed driver products for the exact checked CPU candidate roster.
use super::*;
use shader::native;
use shader_prep::{ArchiveStageReport, CpuPreparationTarget};

pub(super) fn prepare(
    guest: &mut GuestDevice,
    root: &Path,
    target: CpuPreparationTarget,
    stages: &ArchiveStageReport,
    screen: &mut Screen,
    scope: &str,
) -> Result<bool, BootFault> {
    let driver = guest.device.pipeline_compiler();
    let caps = driver.caps();
    // Source IDs stay the same when a loose A/B product shadows the CPU DB.
    // Only the actual shader-keyed bucket may carry across that boundary.
    let diagnostic = platform::native_products_read_only()
        || platform::replay_cache_only()
        || std::env::var_os("ZELDA_NATIVE_PIPELINE_CAPTURE").is_some()
        || std::env::var_os("ZELDA_RGP_PIPELINE_MAP").is_some();
    let identity =
        (!diagnostic && caps.pipeline_cache_control && caps.driver_pipeline_key.is_some())
            .then(platform::host::executable_build_id)
            .flatten();
    let key = |kind| {
        identity.map(|build| {
            let cache_enabled = std::env::var_os("VK_ENABLE_PIPELINE_CACHE");
            let mut bytes = format!(
                "archive-driver-v1:{scope}:{kind}:{}:{caps:?}:{cache_enabled:?}",
                native::compiler_identity(),
            )
            .into_bytes();
            bytes.extend_from_slice(build);
            let mut ids = |items: &[[u8; 32]]| {
                bytes.extend_from_slice(&(items.len() as u64).to_le_bytes());
                bytes.extend(items.iter().flatten());
            };
            if kind == "compute" {
                ids(stages.compute_candidates());
            } else {
                ids(stages.libraries.candidates());
                ids(stages.mixed_sampled_candidates());
                ids(stages.guarded_constants_candidates());
                ids(stages.split_sampled_slot_candidates());
                let pairs = stages.libraries.paired_candidates();
                bytes.extend_from_slice(&(pairs.len() as u64).to_le_bytes());
                for pair in pairs {
                    bytes.extend_from_slice(&pair.task);
                    bytes.extend_from_slice(&pair.mesh);
                }
            }
            native::preparation_digest(&bytes)
        })
    };
    let mut all = true;
    if !stages.compute_candidates().is_empty() {
        let reuse = prepare_domain(&driver, "compute", key("compute"), diagnostic, |verify| {
            let compute = guest.shaders.prepare_archive_compute(
                &guest.device,
                root,
                stages.compute_candidates(),
                |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
            )?;
            eprintln!(
                "nvn: archive driver compute scope={scope} verifying={verify} declarations={} candidates={} \
                 uncovered_sources={} cache_hits={} created={} shared_product={} declined={} failed={} elapsed_ms={} \
                 creation_or_restore_not_residency=true",
                stages.compute_sources,
                stages.compute_candidates().len(),
                stages.compute_sources - stages.compute_candidates().len()
                    + compute.declined
                    + compute.failed,
                compute.cache_hits,
                compute.created,
                compute.shared,
                compute.declined,
                compute.failed,
                compute.elapsed_ms,
            );
            Ok(compute.declined == 0 && compute.failed == 0)
        })?;
        if reuse.reused {
            let jobs = stages.compute_candidates().len();
            screen.show(
                &mut guest.renderer,
                "Prepared compute driver products reused",
                jobs,
                jobs,
            )?;
        }
        all &= reuse.complete;
    }
    let graphics = stages.libraries.candidates().len() + stages.libraries.paired_candidates().len();
    if graphics != 0 {
        let reuse = prepare_domain(&driver, "gpl", key("gpl"), diagnostic, |_| {
            guest.shaders.prepare_archive_libraries(
                &guest.device,
                root,
                target,
                stages,
                |phase, done, total| screen.show(&mut guest.renderer, phase, done, total),
            )
        })?;
        if reuse.reused {
            screen.show(
                &mut guest.renderer,
                "Prepared graphics driver products reused",
                graphics,
                graphics,
            )?;
        }
        all &= reuse.complete;
    }
    Ok(all)
}

struct Coverage {
    complete: bool,
    reused: bool,
}

fn prepare_domain(
    driver: &nvn::PipelineCompiler,
    name: &str,
    key: Option<[u8; 32]>,
    diagnostic: bool,
    mut walk: impl FnMut(bool) -> Result<bool, BootFault>,
) -> Result<Coverage, BootFault> {
    let started = Instant::now();
    let owner = driver.driver_artifacts().zip(key);
    let receipt = |key: &[u8; 32]| key.iter().map(|b| format!("{b:02x}")).collect::<String>();
    if let Some((owner, key)) = &owner {
        match owner.verified_domain(key) {
            Ok(Some(app_hits)) => {
                eprintln!(
                    "native.startup driver domain={name} reused=true key={} application_hits={app_hits} \
                     driver_creations=0 check_us={} per_device_residency=false",
                    receipt(key),
                    started.elapsed().as_micros()
                );
                return Ok(Coverage {
                    complete: true,
                    reused: true,
                });
            }
            Ok(None) => {}
            Err(e) => eprintln!("native.startup driver domain={name} receipt read failed: {e}"),
        }
    }
    let ready = walk(false)?;
    let durable = if ready {
        if let Some((owner, key)) = owner {
            match owner.begin_verification() {
                Ok(verification) => {
                    let ready = walk(true)?;
                    match verification.seal(&key, ready) {
                        Ok(Some(app_hits)) => {
                            eprintln!(
                                "native.startup driver domain={name} persisted=true key={} application_hits={app_hits} \
                                 elapsed_ms={} per_device_residency=false",
                                receipt(&key),
                                started.elapsed().as_millis(),
                            );
                            true
                        }
                        Ok(None) => false,
                        Err(e) => {
                            eprintln!(
                                "native.startup driver domain={name} receipt write failed: {e}"
                            );
                            false
                        }
                    }
                }
                Err(e) => {
                    eprintln!("native.startup driver domain={name} verification unavailable: {e}");
                    false
                }
            }
        } else {
            false
        }
    } else {
        false
    };
    if !durable {
        eprintln!(
            "native.startup driver domain={name} persisted=false producer_ready={ready} \
             qualifying_identity={} diagnostic={diagnostic}",
            key.is_some(),
        );
    }
    Ok(Coverage {
        complete: durable || (diagnostic && ready),
        reused: false,
    })
}
