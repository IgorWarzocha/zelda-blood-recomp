//! Selectively retain expensive immutable compiler results, never runtime owners.
use super::{artifact_codec::Codec, *};
use std::{borrow::Cow, fs, io::Read, path::Path};

const MAGIC: &[u8; 8] = b"TKNSPV03";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Collapse only facts with identical emitted code and interface for this source.
/// Physical views and sampler objects remain live runtime facts.
pub(super) fn specialization<'a>(
    source: &Source,
    requested: &'a Specialization,
) -> Result<Cow<'a, Specialization>, Error> {
    let mut canonical = previous_specialization(source, requested)?;
    if canonical.runtime_sampled_images {
        let dynamic = canonical.runtime_image_directory();
        if !dynamic
            || canonical
                .images
                .iter()
                .any(|image| image.runtime_array(true) && image.count != RUNTIME_SAMPLED_COUNT)
        {
            let canonical = canonical.to_mut();
            canonical.runtime_sampled_images = dynamic;
            for image in &mut canonical.images {
                if image.runtime_array(dynamic) {
                    // The emitted RuntimeArray and guarded map headers do not
                    // depend on occupancy. Exact requests keep the original
                    // count for another device's ordinary descriptor-set path.
                    image.count = RUNTIME_SAMPLED_COUNT;
                }
            }
        }
    }
    let hardware_sampler = |sampler: &SamplerBinding| {
        sampler.address_modes.len() == sampler.count as usize
            && sampler
                .address_modes
                .iter()
                .flatten()
                .all(|&mode| matches!(mode, 1 | 3 | 5 | 6 | 7))
    };
    let directory = canonical.runtime_image_directory();
    if canonical.samplers.iter().any(|sampler| {
        hardware_sampler(sampler)
            && (sampler.address_modes.iter().any(|modes| *modes != [7; 3])
                || (sampler.runtime_array(directory) && sampler.count != 2))
    }) {
        for sampler in canonical
            .to_mut()
            .samplers
            .iter_mut()
            .filter(|s| hardware_sampler(s))
        {
            // native_sampler_policy emits no software policy or fault payload
            // when every element uses hardware-native wrap modes. The actual
            // Vulkan sampler retains these modes at the live binding boundary.
            if sampler.runtime_array(directory) {
                // Keep a valid multi-element representative for the same
                // RuntimeArray and sampler12 header guard. Live requests and
                // descriptor owners retain their actual occupancy and modes.
                sampler.count = 2;
                sampler.address_modes = vec![[7; 3]; 2];
            } else {
                sampler.address_modes.fill([7; 3]);
            }
        }
    }
    if source.info()?.stage == Stage::Vertex && !canonical.inputs.is_empty() {
        // On static-VI or validation-layer fallbacks that retain typed vertex
        // inputs, strip slots this vertex shader never reads so unrelated
        // active attributes never split artifact keys.
        if let Ok(required) = super::preparation::required_vertex_inputs(source) {
            let has_unused = canonical
                .inputs
                .iter()
                .any(|io| required.binary_search(&(io.location, io.component)).is_err());
            if has_unused {
                canonical
                    .to_mut()
                    .inputs
                    .retain(|io| required.binary_search(&(io.location, io.component)).is_ok());
            }
        }
    }
    let default_input = |io: &Io| io.scalar == Scalar::Float && !io.flat;
    let default_inputs = canonical.inputs.iter().any(default_input);
    let unique_inputs = default_inputs && {
        let mut selectors = std::collections::HashSet::with_capacity(canonical.inputs.len());
        canonical
            .inputs
            .iter()
            .all(|io| selectors.insert((io.location as u8, io.component)))
    };
    if canonical.inputs.iter().any(|io| io.per_primitive) || unique_inputs {
        let inputs = &mut canonical.to_mut().inputs;
        // Native declarations and attribute loads default missing slots to
        // Float. Keep duplicate selectors intact because declaration lookup
        // and input-type lookup choose their first and last entries separately.
        if unique_inputs {
            inputs.retain(|io| !default_input(io));
        }
        // PerPrimitive is reflected from emitted outputs, never read from
        // the input override table by this compiler.
        for input in inputs {
            input.per_primitive = false;
        }
    }
    if source.info()?.stage == Stage::Fragment {
        let mask = source.info()?.fragment_mask;
        let outputs = &canonical.fragment_outputs;
        let changes = outputs.iter().enumerate().any(|(location, scalar)| {
            (location >= 8 || (mask >> (location * 4)) & 15 == 0) && *scalar != Scalar::Float
        }) || outputs.last() == Some(&Scalar::Float);
        if changes {
            let outputs = &mut canonical.to_mut().fragment_outputs;
            for (location, scalar) in outputs.iter_mut().enumerate() {
                if location >= 8 || (mask >> (location * 4)) & 15 == 0 {
                    *scalar = Scalar::Float;
                }
            }
            // fragment_declarations also defaults absent exported locations
            // to Float. Attachment count and formats remain PSO/live state.
            while outputs.last() == Some(&Scalar::Float) {
                outputs.pop();
            }
        }
    }
    Ok(canonical)
}

/// Keys written before sampler/default-IO normalization remain usable without
/// rerunning emission or the external optimizer.
pub(super) fn previous_specialization<'a>(
    source: &Source,
    requested: &'a Specialization,
) -> Result<Cow<'a, Specialization>, Error> {
    let sampled_format = |image: &ImageBinding| {
        image.kind == ImageKind::Sampled && image.shape != ImageShape::Buffer && image.format != 0
    };
    let unused_outputs = source.info()?.stage != Stage::Fragment;
    if !requested.images.iter().any(sampled_format)
        && (!unused_outputs || requested.fragment_outputs.is_empty())
    {
        return Ok(Cow::Borrowed(requested));
    }
    let mut canonical = requested.clone();
    for image in canonical
        .images
        .iter_mut()
        .filter(|image| sampled_format(image))
    {
        image.format = 0;
    }
    if unused_outputs {
        canonical.fragment_outputs.clear();
    }
    Ok(Cow::Owned(canonical))
}

pub(super) fn key(source: &Source, specialization: &Specialization) -> [u8; 32] {
    let mut bytes = MAGIC.to_vec();
    let ordinary = env!("ZELDA_DIRECT_COMPILER_ID");
    let selected = super::compiler_identity();
    // Shared election consumes consecutive 16-byte R2UR instructions in a vertex
    // shader on a split guest warp. The vertex header is 16-byte aligned;
    // scanning the complete original code can overselect header/constants,
    // but cannot omit a real group. Legal entries, guards and barriers are
    // still qualified by the decoder/emitter, not by this namespace filter.
    let compiler = if specialization.subgroup_size != 32
        && source.info().is_ok_and(|info| info.stage == Stage::Vertex)
        && has_adjacent_r2ur(source.code())
    {
        selected
    } else {
        ordinary
    };
    bytes.extend_from_slice(compiler.as_bytes());
    // Distinguish direct/validate-only products (tag 2) from spirv-opt -O
    // products (tag 1) so cached artifacts never collide across modes.
    bytes.push(optimizer::mode().artifact_tag());
    bytes.extend_from_slice(&ABI_VERSION.to_le_bytes());
    bytes.extend_from_slice(&source.identity());
    specialization.put(&mut bytes);
    crate::sha256::sha256(&bytes)
}

fn has_adjacent_r2ur(code: &[u8]) -> bool {
    let mut previous = false;
    code.chunks_exact(16).any(|word| {
        let current = u16::from_le_bytes([word[0], word[1]]) & 0xfff == 0x3c2;
        let adjacent = previous && current;
        previous = current;
        adjacent
    })
}

pub(super) fn path(root: &Path, key: &[u8; 32]) -> PathBuf {
    root.join("native-artifacts")
        .join(format!("{}.spv-cache", crate::identity::hex_encode(key)))
}

pub(super) fn load(
    root: &Path,
    key: &[u8; 32],
    source: &Source,
) -> Result<Option<Artifact>, String> {
    let path = path(root, key);
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_BYTES {
        return Err("native artifact file exceeds ingestion limit".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() < 80
        || bytes.len() as u64 > MAX_BYTES
        || &bytes[..8] != MAGIC
        || &bytes[8..40] != key
    {
        return Err("native artifact header/key mismatch".into());
    }
    let end = bytes.len() - 32;
    if crate::sha256::sha256(&bytes[..end]) != bytes[end..] {
        return Err("native artifact checksum mismatch".into());
    }
    let declared = u64::from_le_bytes(bytes[40..48].try_into().unwrap());
    if declared > MAX_BYTES {
        return Err("native artifact decompression limit".into());
    }
    let decoder = zstd::stream::read::Decoder::new(&bytes[48..end]).map_err(|e| e.to_string())?;
    let mut payload = Vec::new();
    decoder
        .take(declared + 1)
        .read_to_end(&mut payload)
        .map_err(|e| e.to_string())?;
    if payload.len() as u64 != declared {
        return Err("native artifact payload size".into());
    }
    let mut input = payload.as_slice();
    // An older product, or one whose stored shape changed, is a miss. The
    // caller compiles that shader again. Checksummed corruption still fails.
    let artifact = match Artifact::get(&mut input) {
        Ok(artifact) => artifact,
        Err(_) => return Ok(None),
    };
    if !input.is_empty()
        || artifact.abi_version != ABI_VERSION
        || artifact.program != source.info().map_err(|e| e.to_string())?
        || artifact.stage != artifact.program.stage
        || artifact.local_size != artifact.program.local_size
        || artifact.spirv.len() < 5
        || artifact.spirv[0] != 0x07230203
    {
        return Err("native artifact complete interface/program mismatch".into());
    }
    if artifact.content_fingerprint() != artifact.fingerprint {
        return Err("native artifact SPIR-V fingerprint mismatch".into());
    }
    Ok(Some(artifact))
}

pub(super) fn remember(root: &Path, key: &[u8; 32], artifact: &Artifact) -> Result<(), String> {
    let mut payload = Vec::new();
    artifact.put(&mut payload);
    if payload.len() as u64 > MAX_BYTES {
        return Err("native artifact exceeds persistence limit".into());
    }
    // Validate the full typed roundtrip against the actual compiler product.
    let mut input = payload.as_slice();
    if Artifact::get(&mut input).as_ref() != Ok(artifact) || !input.is_empty() {
        return Err("native artifact codec roundtrip mismatch".into());
    }
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(
        &zstd::stream::encode_all(payload.as_slice(), 1).map_err(|e| e.to_string())?,
    );
    bytes.extend_from_slice(&crate::sha256::sha256(&bytes));
    crate::ampere::provenance::publish_stage_product(root, &path(root, key), &bytes)
}
