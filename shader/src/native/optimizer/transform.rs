//! Semantic optimizer invocation, validation and complete artifact identity.
use super::{Artifact, CompileFailure, policy, run};

pub(super) fn validate_only(
    artifact: &Artifact,
    dynamic_texture_offsets: bool,
) -> Result<u64, CompileFailure> {
    if artifact.spirv.len() < 5 || artifact.spirv[0] != 0x07230203 {
        return Err(CompileFailure::Optimizer(
            "malformed direct SPIR-V module".into(),
        ));
    }
    let input: Vec<_> = artifact
        .spirv
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let mut options = vec!["--validate-only"];
    if dynamic_texture_offsets {
        options.extend(env!("ZELDA_SPIRV_DYNAMIC_OFFSET_OPTIONS").split_whitespace());
    }
    let _ = run(env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), &options, &input)
        .map_err(CompileFailure::Optimizer)?;
    Ok(input.len() as u64)
}

pub(super) fn optimize(
    artifact: &mut Artifact,
    large_cfg: bool,
    dynamic_texture_offsets: bool,
) -> Result<(u64, u64), CompileFailure> {
    let input: Vec<_> = artifact
        .spirv
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let mut options = policy::options(large_cfg);
    if dynamic_texture_offsets {
        // Match maintenance8's enabled-device contract on input and output.
        options.extend(env!("ZELDA_SPIRV_DYNAMIC_OFFSET_OPTIONS").split_whitespace());
    }
    let output = run(env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), &options, &input)
        .map_err(CompileFailure::Optimizer)?;
    if output.len() < 20 || output.len() % 4 != 0 || output[..4] != 0x07230203u32.to_le_bytes() {
        return Err(CompileFailure::Optimizer(
            "malformed optimized SPIR-V".into(),
        ));
    }
    // The isolated optimizer validates the final module before publishing it.
    // Its successful exit covers both checks with the same enabled options.
    artifact.spirv = output
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let bytes_out = output.len() as u64;
    artifact.fingerprint = ampere_spirv::sha256_parts([
        output.as_slice(),
        &artifact.abi_version.to_le_bytes(),
        &(artifact.stage.native_index() as u32).to_le_bytes(),
    ]);
    Ok((input.len() as u64, bytes_out))
}
