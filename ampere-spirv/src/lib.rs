//! Guest Ampere programs to SPIR-V, with no Maxwell image and no `totk_xlate`.
//!
//! [`compile`] consumes immutable original sources and actual runtime resource
//! types through `shader::native`. [`translate`] is the unspecialized byte API.

#![forbid(unsafe_code)]

mod analysis;
mod attribute;
mod blocks;
mod decode;
#[macro_use]
mod spirv_macros;
mod emit;
mod error;
mod instruction;
pub mod interface;
mod interface_reflect;
mod mesh_info;
mod program;
mod sha256;
mod source;
mod spirv;
mod texture;
pub use sha256::{sha256, sha256_parts};

pub use analysis::analyze;
pub use error::Error;
pub use program::Stage;
pub use program::inspect;
pub use source::{DecodedSource, SourceBytes};

/// Compile the original native source against actual resident resource types.
/// Descriptor counts and scalar classes belong to the specialization identity.
/// Every consumer must preserve the native ABI's immutable source C1 binding.
pub fn compile(
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], &[u8])>,
    specialization: &interface::Specialization,
) -> Result<interface::Artifact, Error> {
    compile_using(control, code, task, specialization, || {
        source::prepare(control, code)
    })
}

fn compile_using(
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], &[u8])>,
    specialization: &interface::Specialization,
    prepare: impl FnOnce() -> Result<std::sync::Arc<source::Prepared>, Error>,
) -> Result<interface::Artifact, Error> {
    use interface::*;
    for sampler in &specialization.samplers {
        if !sampler.valid_policy() {
            return Err(Error::Sampler {
                binding: sampler.binding,
            });
        }
    }
    let stage = program::inspect(control, code)?.stage;
    let mesh = if matches!(stage, Stage::Task | Stage::Mesh) {
        Some(mesh_info::Info::parse(control, code, task, stage)?)
    } else {
        None
    };
    let prepared = prepare()?;
    let mut guest = std::borrow::Cow::Borrowed(&prepared.guest);
    // Source analysis is task-independent. Paired payload/output layout belongs
    // to this compile call and must never decorate the shared source snapshot.
    if let Some(mesh) = mesh {
        guest.to_mut().mesh = Some(mesh);
    }
    let analysis = &prepared.analysis;
    if specialization
        .samplers
        .iter()
        .any(SamplerBinding::uses_runtime_map_policy)
        && !SingleSampledImage::validates(analysis, specialization)
    {
        return Err(Error::Sampler {
            binding: specialization.samplers[0].binding,
        });
    }
    let (emitted, control_flow) = emit::native_module(&guest, &prepared, specialization)?;
    let spirv::Emitted {
        words: spirv,
        interface: reflected,
    } = emitted;
    let fingerprint = artifact_fingerprint(&spirv, guest.stage);
    let (warps, buffer_int64_atomics) = guest_requirements(&guest.words);
    Ok(Artifact {
        fingerprint,
        abi_version: ABI_VERSION,
        stage: guest.stage,
        spirv,
        local_size: guest.local_size,
        program: guest.info,
        interface: Interface {
            control_flow,
            constants: analysis.native_constants.clone(),
            first_instance_constant: analysis.first_instance_constant,
            images: specialization.images.clone(),
            samplers: specialization.samplers.clone(),
            image_uses: analysis.images.clone(),
            inputs: reflected.inputs,
            outputs: reflected.outputs,
            global_access: analysis.global_access,
            local_bytes: guest.info.local_bytes,
            shared_bytes: guest.info.shared_bytes,
            required_subgroup: warps.then_some(32),
            writes_shading_rate: reflected.writes_shading_rate,
            required_features: RequiredFeatures {
                cooperative_matrix: reflected.cooperative_matrix,
                vulkan_memory_model: reflected.vulkan_memory_model,
                preserved_float16: reflected.preserved_float16,
                shader_fma: reflected.shader_fma,
                denorm_flush_32: reflected.denorm_flush_32,
                runtime_descriptor_array: specialization.runtime_image_directory(),
                storage8: true,
                storage16: true,
                buffer_int64_atomics,
                storage_image_read_without_format: specialization.images.iter().any(|i| {
                    i.kind == ImageKind::Storage
                        && i.access & ACCESS_READ != 0
                        && i.typed_storage_image().is_none()
                }),
                storage_image_write_without_format: specialization.images.iter().any(|i| {
                    i.kind == ImageKind::Storage
                        && i.access & ACCESS_WRITE != 0
                        && i.typed_storage_image().is_none()
                }),
                ..Default::default()
            },
        },
        mesh_output: reflected.mesh_output,
    })
}

fn artifact_fingerprint(spirv: &[u32], stage: Stage) -> [u8; 32] {
    #[cfg(target_endian = "big")]
    let spirv = spirv.iter().map(|word| word.to_le()).collect::<Vec<_>>();
    sha256_parts([
        rspirv2::cast_words_to_ne_bytes(spirv.as_ref()),
        &interface::ABI_VERSION.to_le_bytes(),
        &(stage.native_index() as u32).to_le_bytes(),
    ])
}

fn guest_requirements(words: &[crate::instruction::Word]) -> (bool, bool) {
    let mut warps = false;
    let mut buffer_int64_atomics = false;
    for word in words {
        let opcode = word.opcode();
        if !warps
            && (matches!(
                opcode,
                0x23c
                    | 0x83b
                    | 0x23a
                    | 0x806
                    | 0x886
                    | 0x589
                    | 0x989
                    | 0xf89
                    | 0x3a1
                    | 0x3c4
                    | 0x3c2
            ) || (matches!(opcode, 0x919 | 0x9c3) && matches!(word.bits(72, 8), 0 | 56..=60)))
        {
            warps = true;
        }
        if !buffer_int64_atomics
            && matches!(opcode, 0x98e | 0x9a8 | 0x3a8 | 0x3a9)
            && matches!(word.bits(73, 3), 2 | 5)
        {
            buffer_int64_atomics = true;
        }
        if warps && buffer_int64_atomics {
            break;
        }
    }
    (warps, buffer_int64_atomics)
}

/// Native ABI SPIR-V without resource or stage specialization. Useful for
/// source diagnostics, not a substitute for actual runtime binding facts.
/// This uses the same immutable source C1 contract as [`compile`].
pub fn translate(control: &[u8], code: &[u8]) -> Result<Vec<u8>, Error> {
    let artifact = compile(control, code, None, &Default::default())?;
    Ok(artifact
        .spirv
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect())
}

/// Vertex entry kept for callers that already ask for that stage.
pub fn translate_vertex(control: &[u8], code: &[u8]) -> Result<Vec<u8>, Error> {
    let module = translate(control, code)?;
    if !matches!(program::inspect(control, code)?.stage, Stage::Vertex) {
        return Err(Error::NotVertex);
    }
    Ok(module)
}
