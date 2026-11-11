//! Replay checksummed real full-answer captures through the owning service.
//! No Vulkan device, invented shader inputs, or alternative compiler path.

use std::path::PathBuf;
use std::time::Instant;

use super::{ServicePaths, ShaderService};
use crate::{HostCaps, ShaderRequest, SubgroupSizes, TranslatedShader};

/// CLI entry used by `captured-preparation`. Cache must not already exist.
pub fn run(args: &[String]) -> Result<(), String> {
    if args.first().is_some_and(|mode| mode == "archives") {
        return archive_run(&args[1..]);
    }
    if args.len() != 14 && !(args.len() == 15 && args[14] == "--current-native") {
        return Err("usage: captured-preparation serial|parallel startup|runtime CAPTURE_ROOT NEW_CACHE TRANSLATOR PHYSICAL_STORAGE FLOAT64 STORAGE_ALIGN SUBGROUP GATHER_BITS GEOMETRY_SUBGROUP MATRIX_SHARED MAX_REQUESTS cold|disk|memory [--current-native]; booleans are 0|1; geometry 0 means unset; MAX_REQUESTS=0 selects all; --current-native requires exact native-source provenance/originals".into());
    }
    let cache_state = args[13].as_str();
    if !matches!(cache_state, "cold" | "disk" | "memory") {
        return Err("cache state must be cold|disk|memory".into());
    }
    let parallel = match args[0].as_str() {
        "parallel" => true,
        "serial" => false,
        _ => return Err("mode must be serial|parallel".into()),
    };
    let startup = match args[1].as_str() {
        "startup" => true,
        "runtime" => false,
        _ => return Err("phase must be startup|runtime".into()),
    };
    let capture = PathBuf::from(&args[2]);
    let cache = PathBuf::from(&args[3]);
    let translator = PathBuf::from(&args[4]);
    let number = |index: usize| args[index].parse::<u32>().map_err(|e| e.to_string());
    let boolean = |index| match number(index)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("boolean must be 0|1".to_string()),
    };
    let matrix_shared = number(11)?;
    let host = HostCaps {
        physical_storage: boolean(5)?,
        float64: boolean(6)?,
        storage_align: number(7)?,
        subgroup: SubgroupSizes {
            vertex: number(8)?,
            fragment: number(8)?,
            compute: if matrix_shared == 0 { number(8)? } else { 32 },
        },
        gather_bits: number(9)?,
    };
    // The final two values are geometry subgroup and matrix shared memory.
    let geometry = number(10)?;
    if cache.exists() {
        return Err(
            "benchmark cache already exists; choose a new directory (never cleared)".into(),
        );
    }
    let mut variants = super::variants::known(&capture).map_err(|e| format!("{e:?}"))?;
    let retained = variants.len();
    let limit = number(12)? as usize;
    if limit != 0 {
        variants.truncate(limit);
    }
    println!(
        "capture_selection=first_sorted retained={retained} selected={} limit={limit}",
        variants.len()
    );
    if variants.is_empty() {
        return Err("no real full-answer .variant captures found".into());
    }
    let mut sources = variants
        .iter()
        .map(|id| super::variants::read(&capture, id))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{e:?}"))?;
    if args.len() == 15 {
        // Reuse the production source-owner path. Historical portable bytes
        // cannot validate a native lowerer change (they may have lost stores).
        let mut rebasing = ShaderService::open(ServicePaths {
            translator: translator.clone(),
            cache_dir: capture.clone(),
            identity: None,
        });
        rebasing.set_host(host);
        rebasing.set_matrix_host(matrix_shared);
        if geometry != 0 {
            rebasing.set_geometry_host(geometry);
        }
        let mut state = super::state::lock(&rebasing.shared);
        for source in &mut sources {
            super::rebase::input(&mut state, source).map_err(|e| format!("{e:?}"))?;
        }
        println!("native_sources=current lowerer={}", env!("ZELDA_AMPERE_ID"));
    }
    let requests = sources
        .iter()
        .map(|s| ShaderRequest {
            stage: s.stage,
            control: &s.control,
            code: &s.code,
            c1: &s.c1,
            answers: &s.answers,
        })
        .collect::<Vec<_>>();
    let mut raw = Vec::new();
    for id in &variants {
        let path = capture
            .join("variants")
            .join(format!("{}.variant", crate::identity::hex_encode(id)));
        raw.extend_from_slice(&crate::sha256::sha256(
            &std::fs::read(path).map_err(|e| e.to_string())?,
        ));
    }
    println!(
        "captures={} capture_digest={} mode={} budget={} workers_limit={} host={host:?} geometry={geometry} matrix_shared={matrix_shared} cache={}",
        requests.len(),
        crate::identity::hex_encode(&crate::sha256::sha256(&raw)),
        args[0],
        args[1],
        if parallel {
            super::translate::worker_limit(startup)
        } else {
            1
        },
        cache.display()
    );
    let paths = ServicePaths {
        translator,
        cache_dir: cache,
        identity: None,
    };
    println!(
        "compiler_identity={}",
        crate::identity::hex_encode(&super::input::resolve_identity(&paths))
    );
    let open = || {
        let mut service = ShaderService::open(paths.clone());
        service.set_host(host);
        if geometry != 0 {
            service.set_geometry_host(geometry);
        }
        service.set_matrix_host(matrix_shared);
        super::state::lock(&service.shared).preparing = startup;
        service
    };
    let mut service = open();
    let expected = measure(&mut service, &requests, parallel, "cold")?;
    service.finish_preparation();
    drop(service);
    if cache_state != "cold" {
        let mut service = open();
        let disk = measure(&mut service, &requests, parallel, "disk_warm")?;
        if disk != expected {
            return Err("disk-warm output differs from cold".into());
        }
        drop(disk);
        if cache_state == "memory" {
            let memory = measure(&mut service, &requests, parallel, "memory_warm")?;
            if memory != expected {
                return Err("memory-warm output differs from cold".into());
            }
        }
        service.finish_preparation();
    }
    let fingerprints = expected
        .iter()
        .flat_map(|shader| crate::sha256::sha256(format!("{shader:?}").as_bytes()))
        .collect::<Vec<_>>();
    println!(
        "output_digest={} cache_state={cache_state} warm_equality={}",
        crate::identity::hex_encode(&crate::sha256::sha256(&fingerprints)),
        if cache_state == "cold" {
            "not_run"
        } else {
            "PASS"
        }
    );
    Ok(())
}

/// Offline source preparation using the production pull API and actual inventory.
/// A batch limit is only for bounded inspection, never normal readiness coverage.
fn archive_run(args: &[String]) -> Result<(), String> {
    if args.len() != 11 {
        return Err("usage: captured-preparation archives NATIVE_SOURCE_ROOT CACHE TRANSLATOR PHYSICAL_STORAGE FLOAT64 STORAGE_ALIGN SUBGROUP GATHER_BITS GEOMETRY_SUBGROUP MATRIX_SHARED MAX_BATCHES; supply actual device facts; MAX_BATCHES=0 prepares the whole inventory, nonzero is explicitly partial inspection".into());
    }
    let number = |at: usize| args[at].parse::<u32>().map_err(|e| e.to_string());
    let boolean = |at| match number(at)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("boolean must be 0|1".to_owned()),
    };
    let matrix = number(9)?;
    let mut service = ShaderService::open(ServicePaths {
        translator: PathBuf::from(&args[2]),
        cache_dir: PathBuf::from(&args[1]),
        identity: None,
    });
    service.set_host(HostCaps {
        physical_storage: boolean(3)?,
        float64: boolean(4)?,
        storage_align: number(5)?,
        subgroup: SubgroupSizes {
            vertex: number(6)?,
            fragment: number(6)?,
            compute: if matrix == 0 { number(6)? } else { 32 },
        },
        gather_bits: number(7)?,
    });
    let geometry = number(8)?;
    if geometry != 0 {
        service.set_geometry_host(geometry);
    }
    service.set_matrix_host(matrix);
    let mut plan = service
        .archive_preparation(std::path::Path::new(&args[0]))
        .map_err(|e| format!("{e:?}"))?;
    let limit = number(10)? as usize;
    let mut batches = 0;
    while let Some(shaders) = service
        .prepare_archive_batch(&mut plan, |_, _| Ok(()))
        .map_err(|e| format!("{e:?}"))?
    {
        batches += 1;
        for shader in shaders {
            println!(
                "archive_source stage={:?} input={:?} key={:?} words={} source_only=true native_pipeline=NOT_PREPARED",
                shader.stage,
                shader.input_id,
                shader.cache_key,
                shader.spirv.len()
            );
        }
        service.finish_preparation();
        if limit != 0 && batches == limit {
            break;
        }
    }
    let stats = plan.stats();
    println!(
        "archive_source_summary stats={stats:?} coverage={} native_pipeline=NOT_PREPARED",
        if stats.completed == stats.total {
            "whole-inventory-classified"
        } else {
            "PARTIAL-INSPECTION"
        }
    );
    service.finish_preparation();
    Ok(())
}

fn measure(
    service: &mut ShaderService,
    requests: &[ShaderRequest<'_>],
    parallel: bool,
    phase: &str,
) -> Result<Vec<TranslatedShader>, String> {
    let before = service.counts();
    let started = Instant::now();
    let outputs = if parallel {
        service.get_many(requests)
    } else {
        // The pre-pool service's synchronous path: one compiler child and the
        // owner lock held through cache IO, translation and validation.
        let mut state = super::state::lock(&service.shared);
        requests
            .iter()
            .map(|r| super::resolve::resolve(&mut state, r).map(super::resolve::Outcome::shader))
            .collect()
    }
    .map_err(|e| format!("{phase}: {e:?}"))?;
    let elapsed = started.elapsed();
    let counts = service.counts();
    if counts.failures != before.failures
        || (phase != "cold" && counts.translated != before.translated)
    {
        return Err(format!(
            "{phase}: failed shader or unexpected warm compilation"
        ));
    }
    println!(
        "phase={phase} requests={} elapsed_ms={:.3} translated={} failures={} keys={}",
        requests.len(),
        elapsed.as_secs_f64() * 1000.0,
        counts.translated - before.translated,
        counts.failures - before.failures,
        counts.keys
    );
    Ok(outputs)
}
