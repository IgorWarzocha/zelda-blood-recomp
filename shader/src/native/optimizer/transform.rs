//! Semantic optimizer invocation, validation and complete artifact identity.
use super::{Artifact, CompileFailure, policy, run};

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
    let mut validation = vec!["--target-env", "vulkan1.4", "-"];
    if dynamic_texture_offsets {
        // Match maintenance8's enabled-device contract on input and output.
        let flags = env!("ZELDA_SPIRV_DYNAMIC_OFFSET_OPTIONS").split_whitespace();
        options.extend(flags.clone());
        validation.extend(flags);
    }
    let output = run(env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), &options, &input)
        .map_err(CompileFailure::Optimizer)?;
    if output.len() < 20 || output.len() % 4 != 0 || output[..4] != 0x07230203u32.to_le_bytes() {
        return Err(CompileFailure::Optimizer(
            "malformed optimized SPIR-V".into(),
        ));
    }
    run(env!("ZELDA_SPIRV_VAL_PATH"), &validation, &output).map_err(CompileFailure::Optimizer)?;
    artifact.spirv = output
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let mut identity = output;
    let bytes_out = identity.len() as u64;
    identity.extend_from_slice(&artifact.abi_version.to_le_bytes());
    identity.extend_from_slice(&(artifact.stage.native_index() as u32).to_le_bytes());
    artifact.fingerprint = crate::sha256::sha256(&identity);
    Ok((input.len() as u64, bytes_out))
}
