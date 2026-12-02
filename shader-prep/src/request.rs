//! Checked execution-device request and frozen archive input selection.
use super::*;
use std::{collections::HashMap, path::PathBuf, time::Instant};

pub(super) fn run(args: &[String]) -> Result<bool, String> {
    let [mode, request_path, ..] = args else {
        return Err(USAGE.into());
    };
    let request =
        std::fs::read_to_string(request_path).map_err(|e| format!("preparation request: {e}"))?;
    let mut fields = HashMap::new();
    for line in request.lines() {
        let (key, value) = line
            .split_once('\t')
            .ok_or("invalid preparation request field")?;
        if value.is_empty() || value.contains('\t') || fields.insert(key, value).is_some() {
            return Err("duplicate or empty preparation request field".into());
        }
    }
    let value = |key| {
        fields
            .get(key)
            .copied()
            .ok_or_else(|| format!("missing preparation request {key}"))
    };
    let version = value("version")?;
    if version != "10"
        || fields.len() != 20
        || value("target_route")? != "native"
        || value("compiler")? != shader::native::compiler_identity()
    {
        return Err(
            "expected a current native NVN preparation request and matching compiler identity"
                .into(),
        );
    }
    let source = value("source_root")?;
    let scope = value("scope")?;
    if value("policy")? != "chunks" || value("chunk_size")? != "5000" {
        return Err("preparation work policy must be fixed 5000-job chunks".into());
    }
    if !boolean(value("optimize")?)? {
        return Err("unoptimized preparation requests are no longer supported".into());
    }
    shader::native::verify_optimizer().map_err(|e| e.to_string())?;
    let graphics = graphics_device(
        value("graphics_subgroups")?,
        value("sampled_capacity_limit")?,
    )?;
    let target = CpuPreparationTarget {
        canonical_vertex_inputs: true,
        sampled_limit: graphics.1,
        graphics_subgroups: graphics.0,
        compute_subgroup_size: value("compute_subgroup_size")?
            .parse()
            .map_err(|_| "invalid compute subgroup")?,
        dynamic_texture_offsets: boolean(value("dynamic_offsets")?)?,
        cooperative_matrix: boolean(value("cooperative_matrix")?)?,
        vulkan_memory_model: boolean(value("vulkan_memory_model")?)?,
        preserved_float16: boolean(value("preserved_float16")?)?,
        shader_fma: n::FmaFeatures::from_bits(
            value("shader_fma")?
                .parse()
                .map_err(|_| "invalid FMA widths")?,
        )
        .ok_or("invalid FMA widths")?,
        denorm_flush_32: boolean(value("denorm_flush_32")?)?,
        device_subgroup_size: value("device_subgroup_size")?
            .parse()
            .map_err(|_| "invalid device subgroup")?,
        max_compute_workgroup_subgroups: value("max_compute_workgroup_subgroups")?
            .parse()
            .map_err(|_| "invalid workgroup subgroup limit")?,
    };
    if graphics.0[5] != target.compute_subgroup_size
        || !target.compute_subgroup_size.is_power_of_two()
        || target.compute_subgroup_size > 128
        || value("fault_source")? != "-"
        || (target.cooperative_matrix
            && (target.compute_subgroup_size != 32 || !target.vulkan_memory_model))
    {
        return Err("invalid native NVN target device facts".into());
    }
    if let [mode, _, romfs, evidence] = args {
        if mode == "--plan-archive" && scope == "known" {
            let root = Path::new(source);
            if !root.is_absolute()
                || !root.ends_with("native-source")
                || root.canonicalize().map_err(|e| e.to_string())? != root
            {
                return Err("archive preparation requires its canonical source root".into());
            }
            return stream::selection::plan_archive(
                root,
                Path::new(romfs),
                Path::new(evidence),
                target,
                graphics,
            )
            .map(|()| true);
        }
    }
    if let [mode, _, manifest] = args {
        if mode == "--plan-selected" || mode == "--compile-selected" {
            let root = Path::new(source);
            if scope != "known"
                || !root.is_absolute()
                || !root.ends_with("native-source")
                || root.canonicalize().map_err(|e| e.to_string())? != root
            {
                return Err("selected preparation requires its canonical known source root".into());
            }
            return stream::selection::run(mode, root, Path::new(manifest), target, graphics)
                .map(|()| true);
        }
    }
    if mode == "--compute-recipes" {
        let files = &args[2..];
        if files.is_empty() || !matches!(scope, "known" | "archive" | "warm") {
            return Err(USAGE.into());
        }
        return recipes::prepare_selected(Path::new(source), files, target).map(|()| true);
    }
    if mode == "--graphics-requests" {
        if args.len() < 3 || !matches!(scope, "known" | "archive" | "warm") {
            return Err(USAGE.into());
        }
        return stream::prepare_selected_graphics(Path::new(source), &args[2..], target, graphics)
            .map(|()| true);
    }
    let [_, _, romfs, cache] = args else {
        return Err(USAGE.into());
    };
    if mode != "--archive" || scope != "archive" {
        return Err(USAGE.into());
    }
    let romfs = PathBuf::from(romfs);
    let cache = PathBuf::from(cache);
    let started = Instant::now();
    let mut pulse = Instant::now();
    let assets =
        discovery::prepare_shader_sources_with_assets(&romfs, &cache, &mut |done, total| {
            if pulse.elapsed().as_secs() >= 5 {
                eprintln!("prepare-shaders: archive discovery={done}/{total}");
                pulse = Instant::now();
            }
            Ok(())
        })
        .map_err(|e| format!("archive discovery: {e:?}"))?;
    eprintln!(
        "prepare-shaders: discovery_ms={} execution_target={target:?} compiler={}; CPU-only producer",
        started.elapsed().as_millis(),
        shader::native::compiler_identity()
    );
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    let report = stream::run(
        &cache.join("native-source"),
        target,
        Some(graphics),
        Some(assets),
        &mut output,
    )
    .map_err(|e| format!("archive CPU preparation: {e}"))?;
    eprintln!(
        "archive coverage incomplete: unresolved_declarations={} manifest={}; completed artifacts retained",
        report.unresolved_declarations,
        report.coverage_manifest.display(),
    );
    Ok(false)
}

const USAGE: &str = "usage: prepare-shaders --plan-archive REQUEST_TSV ROMFS ASSET_EVIDENCE\n       prepare-shaders --archive REQUEST_TSV ROMFS CACHE (standalone archive diagnostic)\n       prepare-shaders --plan-selected|--compile-selected REQUEST_TSV MANIFEST\n       prepare-shaders --compute-recipes REQUEST_TSV native-direct/RECIPE.compute ...\n       prepare-shaders --graphics-requests REQUEST_TSV REQUEST_SHA256 ...";

pub(crate) fn graphics_device(
    subgroups: &str,
    sampled_limit: &str,
) -> Result<([u32; 8], u32), String> {
    let sizes = subgroups
        .split(',')
        .map(|s| s.parse::<u32>().map_err(|_| "invalid graphics subgroup"))
        .collect::<Result<Vec<_>, _>>()?;
    let sizes: [u32; 8] = sizes
        .try_into()
        .map_err(|_| "graphics subgroup map needs V,TC,TE,G,F,C,T,M")?;
    if sizes
        .iter()
        .any(|&n| n != 0 && (!n.is_power_of_two() || n > 128))
    {
        return Err(
            "graphics subgroup widths must be zero (unsupported) or powers of two up to 128".into(),
        );
    }
    let limit = sampled_limit
        .parse::<u32>()
        .map_err(|_| "invalid sampled capacity limit")?;
    Ok((sizes, limit))
}

fn boolean(value: &str) -> Result<bool, String> {
    match value {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err("preparation boolean must be 0 or 1".into()),
    }
}
