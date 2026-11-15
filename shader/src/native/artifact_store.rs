//! Selectively retain expensive immutable compiler results, never runtime owners.
use super::{artifact_codec::Codec, *};
use std::{borrow::Cow, fs, io::Read, path::Path};

const MAGIC: &[u8; 8] = b"TKNSPV01";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Remove only facts the emitter never reads for this source. Physical view
/// formats remain live runtime facts; sampled SPIR-V images have Unknown format.
pub(super) fn specialization<'a>(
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

pub(super) fn key(source: &Source, specialization: &Specialization, optimized: bool) -> [u8; 32] {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(env!("ZELDA_DIRECT_COMPILER_ID").as_bytes());
    bytes.push(u8::from(optimized));
    bytes.extend_from_slice(&ABI_VERSION.to_le_bytes());
    bytes.extend_from_slice(&source.identity());
    specialization.put(&mut bytes);
    crate::sha256::sha256(&bytes)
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
    let artifact = Artifact::get(&mut input).map_err(str::to_owned)?;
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
    crate::ampere::provenance::atomic(&path(root, key), &bytes)
}
