//! Normal RomFS discovery and native CPU preparation without a Vulkan device.
#![deny(unsafe_code)]

#[path = "../shader_preparation.rs"]
mod shader_preparation;
#[path = "../shader_stream.rs"]
mod shader_stream;

use std::{io::Write, path::PathBuf, time::Instant};

fn main() -> std::process::ExitCode {
    if let Some(status) = nvn_old::native::native_preparation_worker() {
        return status;
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("prepare-shaders: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let first = args.next().ok_or("missing preparation arguments")?;
    if first == "--compiler-id" {
        if args.next().is_some() {
            return Err("--compiler-id takes no arguments".into());
        }
        println!("{}", shader::native::compiler_identity());
        return Ok(());
    }
    if first == "--stream" {
        return shader_stream::run(args.collect());
    }
    let usage = "usage: prepare-shaders ROMFS CACHE COMPUTE_SUBGROUP DYNAMIC_OFFSETS COOPERATIVE_MATRIX PRESERVED_FLOAT16 DENORM_FLUSH_32 [FAULT_SOURCE_SHA256] [--graphics-device V,TC,TE,G,F,C,T,M SAMPLED_CAPACITY_LIMIT]; target facts must come from the execution device; booleans are true/false";
    let romfs = PathBuf::from(first);
    let cache = PathBuf::from(args.next().ok_or(usage)?);
    let subgroup = args
        .next()
        .ok_or(usage)?
        .parse::<u32>()
        .map_err(|_| usage)?;
    let offsets = args
        .next()
        .ok_or(usage)?
        .parse::<bool>()
        .map_err(|_| usage)?;
    let matrix = args
        .next()
        .ok_or(usage)?
        .parse::<bool>()
        .map_err(|_| usage)?;
    let preserved_float16 = args
        .next()
        .ok_or(usage)?
        .parse::<bool>()
        .map_err(|_| usage)?;
    let denorm_flush_32 = args
        .next()
        .ok_or(usage)?
        .parse::<bool>()
        .map_err(|_| usage)?;
    let tail: Vec<_> = args.collect();
    let (fault_source, graphics) = match tail.as_slice() {
        [] => (None, None),
        [fault] => (Some(digest(fault)?), None),
        [flag, widths, capacity] if flag == "--graphics-device" => (
            None,
            Some(shader_stream::graphics_device(widths, capacity)?),
        ),
        [fault, flag, widths, capacity] if flag == "--graphics-device" => (
            Some(digest(fault)?),
            Some(shader_stream::graphics_device(widths, capacity)?),
        ),
        _ => return Err(usage.into()),
    };
    if !subgroup.is_power_of_two()
        || subgroup > 128
        || graphics.is_some_and(|(sizes, _)| sizes[5] != subgroup)
    {
        return Err(usage.into());
    }
    let target = nvn_old::native::CpuPreparationTarget {
        native_exact: false,
        compute_subgroup_size: subgroup,
        dynamic_texture_offsets: offsets,
        cooperative_matrix: matrix,
        preserved_float16,
        denorm_flush_32,
    };
    eprintln!(
        "prepare-shaders: execution_target={target:?} fault_source={fault_source:02x?}; CPU artifacts only, no Vulkan initialization or pipeline readiness"
    );
    let started = Instant::now();
    let discovery = Instant::now();
    let mut last_progress = Instant::now();
    let assets = shader_preparation::prepare_shader_sources_with_assets(
        &romfs,
        &cache,
        &mut |done, total| {
            if last_progress.elapsed().as_secs() >= 5 {
                eprintln!("prepare-shaders: discovery={done}/{total}");
                last_progress = Instant::now();
            }
            Ok(())
        },
    )
    .map_err(|error| format!("discovery: {error:?}"))?;
    let discovery_ms = discovery.elapsed().as_millis();
    let mut receipts = std::io::BufWriter::new(std::io::stdout().lock());
    let report = nvn_old::native::prepare_native_cpu(
        &cache.join("native-source"),
        target,
        fault_source,
        graphics,
        Some(assets),
        &mut receipts,
    )
    .map_err(|error| format!("CPU preparation: {error:?}"))?;
    writeln!(
        receipts,
        "summary\tdiscovery_ms={discovery_ms}\ttotal_ms={}\t{report:?}",
        started.elapsed().as_millis()
    )
    .and_then(|()| receipts.flush())
    .map_err(|error| format!("receipt: {error}"))?;
    eprintln!(
        "prepare-shaders: complete discovery_ms={discovery_ms} total_ms={} {report:?}; artifacts persisted by the normal compiler store, no driver or gameplay acceptance",
        started.elapsed().as_millis()
    );
    if !report.whole_title_ready {
        return Err(format!(
            "offline coverage incomplete: unresolved_declarations={} retained_graphics_unavailable={} manifest={}; completed artifacts retained, no whole-title-ready claim",
            report.unresolved_declarations, report.graphics_unavailable, report.coverage_manifest
        ));
    }
    Ok(())
}

fn digest(value: &str) -> Result<[u8; 32], String> {
    if value.len() != 64 || !value.is_ascii() {
        return Err("fault source must be 64 hex digits".into());
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let pair = std::str::from_utf8(pair).map_err(|error| error.to_string())?;
        *byte = u8::from_str_radix(pair, 16).map_err(|error| error.to_string())?;
    }
    Ok(bytes)
}
