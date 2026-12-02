//! One actual cold compiler job, before host/SDL/Vulkan initialization.
use super::*;

pub(super) fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    if args.len() < 12 {
        return Err("invalid native preparation job arguments".into());
    }
    let root = Path::new(&args[0]);
    let kind = args[1].to_str().ok_or("invalid job kind")?;
    let token = args[2].to_str().ok_or("invalid job token")?;
    let (vulkan_memory_model, graphics_subgroups, sampled_limit, canonical_vertex_inputs) =
        match (kind, &args[12..]) {
            ("original", [flag, subgroups, limit, canonical]) => {
                let vmm = match flag.to_str() {
                    Some("1") => true,
                    Some("0") => false,
                    _ => return Err("invalid native preparation job target".into()),
                };
                let (widths, limit) = request::graphics_device(
                    subgroups.to_str().ok_or("invalid graphics subgroups")?,
                    limit.to_str().ok_or("invalid sampled limit")?,
                )?;
                let canonical = match canonical.to_str() {
                    Some("1") => true,
                    Some("0") => false,
                    _ => return Err("invalid native preparation vertex input policy".into()),
                };
                (vmm, widths, limit, canonical)
            }
            ("exact" | "exact-record" | "candidate", []) => (false, [0; 8], 0, false), // already in the record
            _ => return Err("invalid native preparation job target".into()),
        };
    let target = CpuPreparationTarget {
        canonical_vertex_inputs,
        sampled_limit,
        graphics_subgroups,
        compute_subgroup_size: args[3]
            .to_str()
            .ok_or("invalid subgroup")?
            .parse()
            .map_err(|_| "invalid subgroup")?,
        dynamic_texture_offsets: args[4].to_str() == Some("1"),
        cooperative_matrix: args[5].to_str() == Some("1"),
        vulkan_memory_model,
        preserved_float16: args[6].to_str() == Some("1"),
        denorm_flush_32: args[7].to_str() == Some("1"),
        shader_fma: n::FmaFeatures::from_bits(
            args[8]
                .to_str()
                .ok_or("invalid FMA widths")?
                .parse()
                .map_err(|_| "invalid FMA widths")?,
        )
        .ok_or("invalid FMA widths")?,
        device_subgroup_size: args[10]
            .to_str()
            .ok_or("invalid device subgroup")?
            .parse()
            .map_err(|_| "invalid device subgroup")?,
        max_compute_workgroup_subgroups: args[11]
            .to_str()
            .ok_or("invalid workgroup subgroup limit")?
            .parse()
            .map_err(|_| "invalid workgroup subgroup limit")?,
    };
    if !target.compute_subgroup_size.is_power_of_two()
        || target.compute_subgroup_size > 128
        || (target.device_subgroup_size != 0
            && (!target.device_subgroup_size.is_power_of_two()
                || target.device_subgroup_size > 128))
        || !["0", "1"].contains(&args[4].to_str().unwrap_or(""))
        || !["0", "1"].contains(&args[5].to_str().unwrap_or(""))
        || !["0", "1"].contains(&args[6].to_str().unwrap_or(""))
        || !["0", "1"].contains(&args[7].to_str().unwrap_or(""))
    {
        return Err("invalid native compiler target".into());
    }
    if args[9] != "-" {
        return Err("offline native jobs do not support fault instrumentation".into());
    }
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
                compiler.compile(&source, &request.specialization)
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
            let original = if let Some((mesh, task)) = token.split_once(':') {
                let mesh = digest(mesh)?;
                sources::Original {
                    digest: mesh,
                    pair: Some(sources::ArchivePair {
                        mesh,
                        task: digest(task)?,
                    }),
                }
            } else {
                sources::Original {
                    digest: digest(token)?,
                    pair: None,
                }
            };
            match sources::compile_one_direct(root, original, target, &mut compiler)? {
                sources::Outcome::Compute(artifact) => {
                    println!("compute\t{}", hex(&artifact.fingerprint))
                }
                sources::Outcome::Graphics(artifact) => {
                    println!("graphics\t{}", hex(&artifact.fingerprint))
                }
                sources::Outcome::Unavailable(detail) => {
                    println!("unavailable\t{}", hex(bounded_detail(&detail).as_bytes()))
                }
                sources::Outcome::Typed => {
                    return Err("original job became a typed-only source".into());
                }
            }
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
