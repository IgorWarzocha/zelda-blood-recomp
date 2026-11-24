//! Guest Ampere programs to SPIR-V, with no Maxwell image and no `totk_xlate`.
//!
//! [`compile`] consumes immutable original sources and actual runtime resource
//! types through `shader::native`. [`translate`] is the unspecialized byte API.

#![forbid(unsafe_code)]

mod analysis;
mod attribute;
mod blocks;
mod decode;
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
pub use source::DecodedSource;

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
    let (bytes, control_flow) = emit::native_module(&guest, &prepared, specialization)?;
    let fingerprint = sha256_parts([
        bytes.as_slice(),
        &ABI_VERSION.to_le_bytes(),
        &(guest.stage.native_index() as u32).to_le_bytes(),
    ]);
    let spirv: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    let (inputs, outputs, writes_shading_rate) = interface_reflect::reflect(&spirv)?;
    let mut cooperative_matrix = false;
    let mut vulkan_memory_model = false;
    let mut preserved_float16 = false;
    let mut denorm_flush_32 = false;
    let mut fma_types = FmaTypes::default();
    let mut shader_fma = FmaFeatures::default();
    let mut mesh_output = None;
    let mut at = 5;
    while at < spirv.len() {
        let count = (spirv[at] >> 16) as usize;
        if count == 0 || at + count > spirv.len() {
            return Err(Error::Code);
        }
        shader_fma = shader_fma.union(
            fma_types
                .instruction(&spirv[at..at + count])
                .map_err(|_| Error::Code)?,
        );
        cooperative_matrix |= spirv[at] & 0xffff == 17 && spirv.get(at + 1) == Some(&6022);
        vulkan_memory_model |= spirv[at] & 0xffff == 17 && spirv.get(at + 1) == Some(&5345);
        preserved_float16 |= spirv[at] & 0xffff == 17 && spirv.get(at + 1) == Some(&4464);
        denorm_flush_32 |= spirv[at] & 0xffff == 17 && spirv.get(at + 1) == Some(&4465);
        // OpExecutionMode. The same three modes the mesh emitter writes.
        if mesh_output.is_none() && spirv[at] & 0xffff == 16 && count >= 3 {
            mesh_output = match spirv[at + 2] {
                27 => Some(interface::MeshOutput::Points),
                5269 => Some(interface::MeshOutput::Lines),
                5298 => Some(interface::MeshOutput::Triangles),
                _ => None,
            };
        }
        at += count;
    }
    let warps = guest.words.iter().any(|word| {
        matches!(
            word.opcode(),
            0x23c | 0x83b | 0x23a | 0x806 | 0x886 | 0x589 | 0x989 | 0xf89 | 0x3a1 | 0x3c4 | 0x3c2
        ) || (matches!(word.opcode(), 0x919 | 0x9c3) && matches!(word.bits(72, 8), 0 | 56..=60))
    });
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
            inputs,
            outputs,
            global_access: analysis.global_access,
            local_bytes: guest.info.local_bytes,
            shared_bytes: guest.info.shared_bytes,
            required_subgroup: warps.then_some(32),
            writes_shading_rate,
            required_features: RequiredFeatures {
                cooperative_matrix,
                vulkan_memory_model,
                preserved_float16,
                shader_fma,
                denorm_flush_32,
                runtime_descriptor_array: specialization.runtime_image_directory(),
                storage8: true,
                storage16: true,
                buffer_int64_atomics: guest.words.iter().any(|word| {
                    matches!(word.opcode(), 0x98e | 0x9a8 | 0x3a8 | 0x3a9)
                        && matches!(word.bits(73, 3), 2 | 5)
                }),
                storage_image_read_without_format: specialization
                    .images
                    .iter()
                    .any(|i| i.kind == ImageKind::Storage && i.access & ACCESS_READ != 0),
                storage_image_write_without_format: specialization
                    .images
                    .iter()
                    .any(|i| i.kind == ImageKind::Storage && i.access & ACCESS_WRITE != 0),
                ..Default::default()
            },
        },
        mesh_output,
    })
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
