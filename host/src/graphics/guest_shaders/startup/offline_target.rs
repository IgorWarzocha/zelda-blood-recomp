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
    let sampled = caps.sampled_limit;
    n::verify_optimizer().map_err(fault)?;
    let request = format!(
        "version\t10\nscope\tarchive\ncompiler\t{}\nsource_root\t{root_text}\ntarget_route\tnative\ncompute_subgroup_size\t{}\ndevice_subgroup_size\t{}\nmax_compute_workgroup_subgroups\t{}\ndynamic_offsets\t{}\ncooperative_matrix\t{}\npreserved_float16\t{}\nshader_fma\t{}\ndenorm_flush_32\t{}\nvulkan_memory_model\t{}\nfault_source\t-\noptimize\t1\npolicy\tchunks\nchunk_size\t5000\ngraphics_subgroups\t{subgroups}\nsampled_capacity_limit\t{sampled}\n",
        n::compiler_identity(),
        caps.stage_width(n::Stage::Compute),
        caps.subgroup_size,
        caps.max_compute_workgroup_subgroups,
        u8::from(caps.dynamic_texture_offsets),
        u8::from(caps.matrix_wave32()),
        u8::from(caps.preserved_float16),
        caps.shader_fma.bits(),
        u8::from(caps.denorm_flush_32),
        u8::from(caps.vulkan_memory_model),
    );
    let path = root.with_file_name("native-preparation-target.tsv");
    n::publish_preparation_record(&path, request.as_bytes()).map_err(fault)?;
    eprintln!("native.startup offline target={}", path.display());
    Ok(())
}
