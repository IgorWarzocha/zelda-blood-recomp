//! Snapshot the actual desktop execution target for the existing CPU producer.
use super::*;

pub(super) fn capture(root: &Path, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
    std::fs::create_dir_all(root).map_err(fault)?;
    let root = root.canonicalize().map_err(fault)?;
    let root_text = root
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| fault("invalid shader source root for offline preparation"))?;
    let caps = ShaderCaps::from(caps);
    let subgroups = [
        n::Stage::Vertex,
        n::Stage::TessControl,
        n::Stage::TessEval,
        n::Stage::Geometry,
        n::Stage::Fragment,
        n::Stage::Compute,
        n::Stage::Task,
        n::Stage::Mesh,
    ]
    .map(|stage| caps.stage_width(stage).to_string())
    .join(",");
    // This field denotes extra normalization capacity, not a Vulkan limit.
    // Native NVN binds exact descriptor counts and has no extra slot route.
    let request = format!(
        "version\t7\nscope\tarchive\ncompiler\t{}\nsource_root\t{root_text}\ntarget_route\tnative\ncompute_subgroup_size\t{}\ndynamic_offsets\t{}\ncooperative_matrix\t{}\npreserved_float16\t{}\ndenorm_flush_32\t{}\nfault_source\t-\noptimize\t{}\npolicy\tchunks\nchunk_size\t5000\ngraphics_subgroups\t{subgroups}\nsampled_capacity_limit\t0\n",
        n::compiler_identity(),
        caps.stage_width(n::Stage::Compute),
        u8::from(caps.dynamic_texture_offsets),
        u8::from(caps.matrix_wave32()),
        u8::from(caps.preserved_float16),
        u8::from(caps.denorm_flush_32),
        u8::from(n::optimization_enabled().map_err(fault)?),
    );
    let path = root.with_file_name("native-preparation-target.tsv");
    n::publish_preparation_record(&path, request.as_bytes()).map_err(fault)?;
    eprintln!("native.startup offline target={}", path.display());
    Ok(())
}
