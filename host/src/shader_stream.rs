//! Server entry into normal discovery and progressively published CPU products.
use std::{collections::HashMap, path::PathBuf, time::Instant};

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
    if fields.len() != 9
        || value("version")? != "1"
        || value("compiler")? != shader::native::compiler_identity()
    {
        return Err("preparation request schema/compiler identity mismatch".into());
    }
    let _source = value("source_root")?;
    let server_share: u8 = value("server_share")?
        .parse()
        .map_err(|_| "invalid preparation server share")?;
    if server_share > 100 {
        return Err("preparation server share must be 0 through 100".into());
    }
    let optimize = boolean(value("optimize")?)?;
    if shader::native::optimization_enabled().map_err(|e| e.to_string())? != optimize {
        return Err("preparation optimizer mode differs from execution request".into());
    }
    let target = nvn::native::CpuPreparationTarget {
        compute_subgroup_size: value("compute_subgroup_size")?
            .parse()
            .map_err(|_| "invalid compute subgroup")?,
        dynamic_texture_offsets: boolean(value("dynamic_offsets")?)?,
        cooperative_matrix: boolean(value("cooperative_matrix")?)?,
    };
    if !target.compute_subgroup_size.is_power_of_two() || target.compute_subgroup_size > 128 {
        return Err("invalid preparation compute subgroup".into());
    }
    let fault = value("fault_source")?;
    let fault = if fault == "-" {
        None
    } else {
        Some(digest(fault)?)
    };
    let romfs = PathBuf::from(&args[1]);
    let cache = PathBuf::from(&args[2]);
    let started = Instant::now();
    let mut pulse = Instant::now();
    super::shader_preparation::prepare_shader_sources(&romfs, &cache, &mut |done, total| {
        if pulse.elapsed().as_secs() >= 5 {
            eprintln!("prepare-shaders: remote normal discovery={done}/{total}");
            pulse = Instant::now();
        }
        Ok(())
    })
    .map_err(|e| format!("remote normal discovery: {e:?}"))?;
    eprintln!(
        "prepare-shaders: discovery_ms={} execution_target={target:?} compiler={}; CPU-only producer",
        started.elapsed().as_millis(),
        shader::native::compiler_identity()
    );
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    nvn::native::stream_native_cpu(
        &cache.join("native-source"),
        target,
        fault,
        server_share,
        &mut output,
    )
    .map_err(|e| format!("remote production CPU preparation: {e:?}"))?;
    Ok(())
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
