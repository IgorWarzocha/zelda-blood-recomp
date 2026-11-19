//! Separately keyed policy for an observed optimizer allocation failure.
use super::{Artifact, CompileFailure, run};

pub(in crate::native) fn key(normal: &[u8; 32]) -> [u8; 32] {
    static POLICY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    let policy = POLICY.get_or_init(|| crate::sha256::sha256(include_bytes!("bounded.rs")));
    ampere_spirv::sha256_parts([
        normal.as_slice(),
        b"startup-allocation-fallback".as_slice(),
        policy.as_slice(),
    ])
}

pub(in crate::native) fn exhausted(error: &CompileFailure) -> bool {
    let CompileFailure::Optimizer(message) = error else {
        return false;
    };
    [
        "bad_alloc",
        "Cannot allocate memory",
        "memory allocation budget exhausted",
        "out of memory",
    ]
    .iter()
    .any(|pattern| message.contains(pattern))
}

pub(in crate::native) fn optimize(
    artifact: &mut Artifact,
    dynamic_texture_offsets: bool,
) -> Result<(), CompileFailure> {
    let _slot = super::slots::Slot::acquire()?;
    let input: Vec<_> = artifact
        .spirv
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let mut options = vec![
        "--target-env=vulkan1.4",
        "--preserve-bindings",
        "--preserve-interface",
        "--preserve-spec-constants",
        "--local-redundancy-elimination",
        "-",
        "-o",
        "-",
    ];
    if dynamic_texture_offsets {
        options.extend(env!("ZELDA_SPIRV_DYNAMIC_OFFSET_OPTIONS").split_whitespace());
    }
    // This tool validates before running the pass and again before writing.
    let output = run(env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), &options, &input)
        .map_err(CompileFailure::Optimizer)?;
    if output.len() < 20 || output.len() % 4 != 0 || output[..4] != 0x07230203u32.to_le_bytes() {
        return Err(CompileFailure::Optimizer(
            "malformed low-memory optimized SPIR-V".into(),
        ));
    }
    artifact.spirv = output
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    artifact.fingerprint = ampere_spirv::sha256_parts([
        output.as_slice(),
        &artifact.abi_version.to_le_bytes(),
        &(artifact.stage.native_index() as u32).to_le_bytes(),
    ]);
    Ok(())
}
