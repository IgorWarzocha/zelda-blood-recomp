//! Server entry into normal discovery and progressively published CPU products.
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::Instant,
};

pub fn run(args: Vec<String>) -> Result<(), String> {
    if args.len() != 3 {
        return Err("usage: prepare-shaders --stream REQUEST_TSV ROMFS CACHE".into());
    }
    let request =
        std::fs::read_to_string(&args[0]).map_err(|e| format!("preparation request: {e}"))?;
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
    if !matches!((version, fields.len()), ("5", 13) | ("6", 15) | ("7", 16))
        || value("compiler")? != shader::native::compiler_identity()
    {
        return Err("preparation request schema/compiler identity mismatch".into());
    }
    let _source = value("source_root")?;
    if value("policy")? != "chunks" || value("chunk_size")? != "5000" {
        return Err("preparation work policy must be fixed 5000-job chunks".into());
    }
    let optimize = boolean(value("optimize")?)?;
    if shader::native::optimization_enabled().map_err(|e| e.to_string())? != optimize {
        return Err("preparation optimizer mode differs from execution request".into());
    }
    let target = nvn_old::native::CpuPreparationTarget {
        native_exact: if version == "7" {
            match value("target_route")? {
                "native" => true,
                "legacy" => false,
                _ => return Err("invalid preparation target route".into()),
            }
        } else {
            false
        },
        compute_subgroup_size: value("compute_subgroup_size")?
            .parse()
            .map_err(|_| "invalid compute subgroup")?,
        dynamic_texture_offsets: boolean(value("dynamic_offsets")?)?,
        cooperative_matrix: boolean(value("cooperative_matrix")?)?,
        preserved_float16: boolean(value("preserved_float16")?)?,
        denorm_flush_32: boolean(value("denorm_flush_32")?)?,
    };
    let graphics = if version != "5" {
        Some(graphics_device(
            value("graphics_subgroups")?,
            value("sampled_capacity_limit")?,
        )?)
    } else {
        None
    };
    if graphics.is_some_and(|(sizes, _)| sizes[5] != target.compute_subgroup_size) {
        return Err("graphics device map disagrees with compute subgroup".into());
    }
    if !target.compute_subgroup_size.is_power_of_two() || target.compute_subgroup_size > 128 {
        return Err("invalid preparation compute subgroup".into());
    }
    let fault = value("fault_source")?;
    let fault = if fault == "-" {
        None
    } else {
        Some(digest(fault)?)
    };
    if target.native_exact
        && (fault.is_some()
            || graphics.is_none_or(|(_, capacity)| capacity != 0)
            || (target.cooperative_matrix && target.compute_subgroup_size != 32))
    {
        return Err(
            "invalid native exact target (fault capture, sampled capacity or matrix subgroup)"
                .into(),
        );
    }
    let romfs = PathBuf::from(&args[1]);
    let cache = PathBuf::from(&args[2]);
    let mut scope = match value("scope")? {
        "archive" => nvn_old::native::NativePreparationScope::Archive,
        "known" => {
            let manifest = PathBuf::from(&args[0]).with_file_name("source-files.tsv");
            let files = std::fs::read_to_string(manifest).map_err(|e| e.to_string())?;
            let recipe_files = files
                .lines()
                .map(PathBuf::from)
                .filter(|path| path.extension().is_some_and(|ext| ext == "compute"))
                .collect();
            nvn_old::native::NativePreparationScope::Known { recipe_files }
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
            scope = nvn_old::native::NativePreparationScope::PreparedArchive {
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
            super::shader_preparation::prepare_shader_sources_with_assets(
                &romfs,
                &cache,
                &mut |done, total| {
                    if pulse.elapsed().as_secs() >= 5 {
                        eprintln!("prepare-shaders: remote normal discovery={done}/{total}");
                        pulse = Instant::now();
                    }
                    Ok(())
                },
            )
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
    nvn_old::native::stream_native_cpu(
        &cache.join("native-source"),
        scope,
        target,
        fault,
        graphics,
        assets,
        &mut claims,
        &mut output,
    )
    .map_err(|e| format!("remote production CPU preparation: {e:?}"))?;
    Ok(())
}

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
