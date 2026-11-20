//! One actual cold compiler job, before host/SDL/Vulkan initialization.
use super::*;

pub(super) fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    if args.len() != 9 && args.len() != 10 {
        return Err("invalid native preparation job arguments".into());
    }
    let root = Path::new(&args[0]);
    let kind = args[1].to_str().ok_or("invalid job kind")?;
    let token = args[2].to_str().ok_or("invalid job token")?;
    let native_exact = match args.get(9) {
        None => false,
        Some(route) if route == "native" => true,
        _ => return Err("invalid native preparation job route".into()),
    };
    let target = CpuPreparationTarget {
        native_exact,
        compute_subgroup_size: args[3]
            .to_str()
            .ok_or("invalid subgroup")?
            .parse()
            .map_err(|_| "invalid subgroup")?,
        dynamic_texture_offsets: args[4].to_str() == Some("1"),
        cooperative_matrix: args[5].to_str() == Some("1"),
        preserved_float16: args[6].to_str() == Some("1"),
        denorm_flush_32: args[7].to_str() == Some("1"),
    };
    if !target.compute_subgroup_size.is_power_of_two()
        || target.compute_subgroup_size > 128
        || !["0", "1"].contains(&args[4].to_str().unwrap_or(""))
        || !["0", "1"].contains(&args[5].to_str().unwrap_or(""))
        || !["0", "1"].contains(&args[6].to_str().unwrap_or(""))
        || !["0", "1"].contains(&args[7].to_str().unwrap_or(""))
    {
        return Err("invalid native compiler target".into());
    }
    let fault = args[8].to_str().ok_or("invalid fault selector")?;
    let fault = if fault == "-" {
        None
    } else {
        Some(digest(fault)?)
    };
    let mut owner = n::Compiler::default();
    owner.set_directory(root);
    let mut compiler = owner.fork_worker();
    match kind {
        "exact" | "exact-record" | "candidate" => {
            let identity = digest(token)?;
            let request = if kind == "candidate" {
                n::ColdRequest::load_candidate(root, &identity)?
            } else {
                n::ColdRequest::load(root, &identity)?
            };
            let source = request.load_source(root)?;
            let artifact = if kind == "candidate" {
                compiler.compile_candidate(&source, &request.specialization)
            } else {
                compiler.compile(&source, &request.specialization)
            }
            .map_err(|e| e.to_string())?;
            if kind == "exact-record" {
                let (_, key) = compiler
                    .prepared_record(&source, &request.specialization)
                    .map_err(|e| e.to_string())?;
                println!("artifact\t{}\t{}", hex(&artifact.fingerprint), hex(&key));
            } else {
                println!("artifact\t{}", hex(&artifact.fingerprint));
            }
        }
        "original" => {
            match sources::compile_one_direct(root, &digest(token)?, target, fault, &mut compiler)?
            {
                sources::Outcome::Compute(variant) => {
                    println!("compute\t{}", hex(&variant.artifact.fingerprint))
                }
                sources::Outcome::Unavailable(detail) => {
                    println!("unavailable\t{}", hex(bounded_detail(&detail).as_bytes()))
                }
                sources::Outcome::Typed => {
                    return Err("compute job became a typed-only source".into());
                }
            }
        }
        "graphics" => {
            let (key, subgroup) = token.split_once(':').ok_or("graphics job token")?;
            let (subgroup, limit) = subgroup.split_once(':').unwrap_or((subgroup, "0"));
            let limit: u32 = limit.parse().map_err(|_| "invalid graphics device limit")?;
            let subgroup_size: u32 = subgroup.parse().map_err(|_| "graphics subgroup size")?;
            if !subgroup_size.is_power_of_two() || subgroup_size > 128 {
                return Err("graphics subgroup size range".into());
            }
            let request = n::GraphicsRequest::load(root, digest(key)?)?;
            let source = request.load_source(root)?;
            if source.info().map_err(|e| e.to_string())?.stage == n::Stage::Compute {
                return Err("compute source in graphics job".into());
            }
            let spec = if target.native_exact {
                target.project_native(&source, request.specialization, subgroup_size, limit)?
            } else {
                request.for_device(
                    subgroup_size,
                    target.dynamic_texture_offsets,
                    target.cooperative_matrix,
                    target.preserved_float16,
                    target.denorm_flush_32,
                )
            };
            let artifact = compiler
                .compile(&source, &spec)
                .map_err(|e| e.to_string())?;
            println!("artifact\t{}", hex(&artifact.fingerprint));
        }
        "recipe" => {
            let recipes = native_shader::recipes::Recipes::open_selected(root, &[token.into()])
                .map_err(|e| format!("{e:?}"))?
                .take_pending();
            let recipe = recipes.first().ok_or("native recipe missing")?;
            let variant = variants::compile(root, recipe, target, fault, &mut compiler)?;
            println!("compute\t{}", hex(&variant.artifact.fingerprint));
        }
        _ => return Err("unknown native preparation job kind".into()),
    }
    Ok(())
}

fn digest(text: &str) -> Result<[u8; 32], String> {
    let bytes = decode_bytes(text)?;
    bytes
        .try_into()
        .map_err(|_| "native preparation identity width".into())
}
