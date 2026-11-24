//! Checked execution-device request and frozen archive input selection.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::Instant,
};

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
        sampled_limit: graphics.1,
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
    let streaming = match mode.as_str() {
        "--stream" => true,
        "--archive" => false,
        _ => return Err(USAGE.into()),
    };
    let romfs = PathBuf::from(romfs);
    let cache = PathBuf::from(cache);
    let mut scope = match scope {
        "archive" => NativePreparationScope::Archive,
        "known" if streaming => {
            let manifest = PathBuf::from(request_path).with_file_name("source-files.tsv");
            let files = std::fs::read_to_string(manifest).map_err(|e| e.to_string())?;
            let recipe_files = files
                .lines()
                .map(PathBuf::from)
                .filter(|path| path.extension().is_some_and(|ext| ext == "compute"))
                .collect();
            NativePreparationScope::Known { recipe_files }
        }
        _ => return Err("unsupported producer scope".into()),
    };
    let started = Instant::now();
    let mut pulse = Instant::now();
    let prepared_plan = discovery_plan()?;
    let selection = input_selection()?;
    if prepared_plan.is_some() && !scope.is_archive() {
        return Err("discovery plan requires archive preparation scope".into());
    }
    match (prepared_plan.is_some(), selection) {
        (true, Some((recipe_files, graphics_keys))) => {
            scope = NativePreparationScope::PreparedArchive {
                recipe_files,
                graphics_keys,
            };
        }
        (false, None) => {}
        _ => {
            return Err(
                "prepared archive requires both checked discovery plan and input selection".into(),
            );
        }
    }
    let assets = if let Some((path, expected)) = prepared_plan {
        let inventory = shader::archive::vertex_profiles::persistence::load_plan(
            &cache.join("native-source"),
            &path,
            expected,
        )
        .map_err(|e| e.0)?;
        eprintln!(
            "prepare-shaders: checked desktop discovery plan {}; skipping RomFS discovery",
            path.display()
        );
        Some(inventory)
    } else if scope.is_archive() {
        Some(
            discovery::prepare_shader_sources_with_assets(&romfs, &cache, &mut |done, total| {
                if pulse.elapsed().as_secs() >= 5 {
                    eprintln!("prepare-shaders: remote normal discovery={done}/{total}");
                    pulse = Instant::now();
                }
                Ok(())
            })
            .map_err(|e| format!("remote normal discovery: {e:?}"))?,
        )
    } else {
        None
    };
    eprintln!(
        "prepare-shaders: discovery_ms={} execution_target={target:?} compiler={}; CPU-only producer",
        started.elapsed().as_millis(),
        shader::native::compiler_identity()
    );
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    let mut claims = std::io::stdin().lock();
    let report = stream::run(
        &cache.join("native-source"),
        scope,
        target,
        Some(graphics),
        assets,
        streaming.then_some(&mut claims as &mut dyn std::io::BufRead),
        &mut output,
    )
    .map_err(|e| format!("offline CPU preparation: {e}"))?;
    if !streaming {
        eprintln!(
            "offline coverage incomplete: unresolved_declarations={} retained_graphics_unavailable={} manifest={}; completed artifacts retained",
            report.unresolved_declarations,
            report.graphics_unavailable,
            report.coverage_manifest.display(),
        );
    }
    Ok(streaming)
}

const USAGE: &str = "usage: prepare-shaders --stream|--archive REQUEST_TSV ROMFS CACHE\n       prepare-shaders --compute-recipes REQUEST_TSV native-direct/RECIPE.compute ...\n       prepare-shaders --graphics-requests REQUEST_TSV REQUEST_SHA256 ...";

/// Both fields are mandatory: a digest read from the plan itself is not a
/// selected-input proof. Invalid explicit plans fail rather than rediscovering.
fn discovery_plan() -> Result<Option<(PathBuf, [u8; 32])>, String> {
    let path = std::env::var_os("ZELDA_OFFLINE_DISCOVERY_PLAN");
    let expected = std::env::var_os("ZELDA_OFFLINE_DISCOVERY_PLAN_SHA256");
    match (path, expected) {
        (None, None) => Ok(None),
        (Some(path), Some(expected)) if !path.is_empty() => {
            let text = expected.to_str().ok_or("non-UTF8 discovery plan digest")?;
            let sha = digest(text).map_err(|_| "invalid discovery plan SHA256")?;
            Ok(Some((PathBuf::from(path), sha)))
        }
        _ => {
            Err("discovery plan requires paired path and expected SHA256 environment fields".into())
        }
    }
}

type InputSelection = (Vec<PathBuf>, Vec<[u8; 32]>);

/// Pin retained typed jobs to the selected desktop inputs. Old server products
/// remain reusable outputs, never authority to add jobs to this execution.
fn input_selection() -> Result<Option<InputSelection>, String> {
    let path = std::env::var_os("ZELDA_OFFLINE_INPUT_SELECTION");
    let expected = std::env::var_os("ZELDA_OFFLINE_INPUT_SELECTION_SHA256");
    let (path, expected) = match (path, expected) {
        (None, None) => return Ok(None),
        (Some(path), Some(expected)) if !path.is_empty() => (path, expected),
        _ => {
            return Err(
                "input selection requires paired path and expected SHA256 environment fields"
                    .into(),
            );
        }
    };
    let expected = expected.to_str().ok_or("non-UTF8 input selection digest")?;
    let expected = digest(expected).map_err(|_| "invalid input selection SHA256")?;
    let bytes = std::fs::read(path).map_err(|e| format!("input selection: {e}"))?;
    if shader::native::preparation_digest(&bytes) != expected {
        return Err("input selection SHA256 mismatch".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "non-UTF8 input selection")?;
    let mut recipes = HashSet::new();
    let mut graphics = HashSet::new();
    for line in text.lines() {
        let (kind, value) = line
            .split_once('\t')
            .ok_or("invalid input selection field")?;
        match kind {
            "compute" => {
                let key = value
                    .strip_prefix("native-direct/")
                    .and_then(|s| s.strip_suffix(".compute"))
                    .ok_or("invalid selected compute path")?;
                if key.len() != 16
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    return Err("invalid selected compute path".into());
                }
                if !recipes.insert(PathBuf::from(value)) {
                    return Err("duplicate selected compute path".into());
                }
            }
            "graphics" => {
                let key = digest(value).map_err(|_| "invalid selected graphics key")?;
                if !graphics.insert(key) {
                    return Err("duplicate selected graphics key".into());
                }
            }
            _ => return Err("unsupported input selection field".into()),
        }
    }
    let mut recipe_files: Vec<_> = recipes.into_iter().collect();
    let mut graphics_keys: Vec<_> = graphics.into_iter().collect();
    recipe_files.sort_unstable();
    graphics_keys.sort_unstable();
    Ok(Some((recipe_files, graphics_keys)))
}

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

fn digest(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 || !text.is_ascii() {
        return Err("invalid preparation fault source".into());
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
            .map_err(|_| "invalid preparation fault source")?;
    }
    Ok(bytes)
}
