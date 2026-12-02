//! Successful source analysis reduced to archive preparation eligibility.
use super::{artifact_codec::Codec, *};
use std::{fs, io::Read, path::Path};

const MAGIC: &[u8; 8] = b"TKNELG02";
const MAX_BYTES: u64 = 4096;

pub(super) fn key(source: &Source) -> [u8; 32] {
    let mut identity = MAGIC.to_vec();
    // Classification receipts retain no IR, artifact or executable. Their
    // frontend/schema identity preserves unsupported-source invalidation while
    // emitter/optimizer changes retain previously checked classifications.
    identity.extend_from_slice(env!("ZELDA_ELIGIBILITY_STORE_ID").as_bytes());
    identity.extend_from_slice(&source.identity());
    crate::sha256::sha256(&identity)
}

pub(super) fn path(root: &Path, source: &Source) -> PathBuf {
    root.join("native-eligibility").join(format!(
        "{}.eligibility",
        crate::identity::hex_encode(&key(source))
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveEligibility {
    Typed,
    Compute,
    Graphics,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ArchiveProgress {
    pub cache_hits: usize,
    pub analyzed: usize,
}

impl Compiler {
    pub fn archive_progress(&self) -> ArchiveProgress {
        self.archive_progress
    }

    /// Offline admission may reuse a checked classification, but must send a
    /// miss to the owning workers rather than analyze the source on the planner.
    pub fn retained_archive_eligibility(&self, source: &Source) -> Option<ArchiveEligibility> {
        let root = self.directory.as_ref()?;
        load(&path(root, source), &key(source), source)
            .ok()
            .flatten()
    }

    /// This receipt admits only archive preparation, not compilation, resource
    /// coverage or a live pipeline. Failed analyses are never cached as success.
    pub fn archive_eligibility(
        &mut self,
        source: &Source,
    ) -> Result<ArchiveEligibility, CompileFailure> {
        let key = key(source);
        let path = self.directory.as_ref().map(|root| path(root, source));
        if let Some(path) = &path {
            match load(path, &key, source) {
                Ok(Some(eligibility)) => {
                    self.archive_progress.cache_hits += 1;
                    return Ok(eligibility);
                }
                Ok(None) => (),
                Err(error) => eprintln!("native eligibility rejected, analyzing: {error}"),
            }
        }
        self.archive_progress.analyzed += 1;
        let analysis = source.analysis()?;
        let canonical_images = !analysis.has_typed_images()
            || CanonicalSampledLayout::for_analysis(&analysis).is_some();
        let eligibility = match analysis.program.stage {
            Stage::Compute if canonical_images => ArchiveEligibility::Compute,
            Stage::Vertex | Stage::Fragment | Stage::Task | Stage::Mesh if canonical_images => {
                ArchiveEligibility::Graphics
            }
            _ => ArchiveEligibility::Typed,
        };
        if let Some((root, path)) = self.directory.as_ref().zip(path) {
            let mut bytes = MAGIC.to_vec();
            bytes.extend_from_slice(&key);
            analysis.program.put(&mut bytes);
            bytes.push(match eligibility {
                ArchiveEligibility::Typed => 0,
                ArchiveEligibility::Compute => 1,
                ArchiveEligibility::Graphics => 2,
            });
            bytes.extend_from_slice(&crate::sha256::sha256(&bytes));
            crate::ampere::provenance::publish_stage_product(root, &path, &bytes)
                .map_err(CompileFailure::SourcePersistence)?;
        }
        Ok(eligibility)
    }
}

pub(super) fn load(
    path: &Path,
    key: &[u8; 32],
    source: &Source,
) -> Result<Option<ArchiveEligibility>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() < 73
        || bytes.len() as u64 > MAX_BYTES
        || &bytes[..8] != MAGIC
        || bytes[8..40] != *key
    {
        return Err("native eligibility header/key/extent mismatch".into());
    }
    let end = bytes.len() - 32;
    if crate::sha256::sha256(&bytes[..end]) != bytes[end..] {
        return Err("native eligibility checksum mismatch".into());
    }
    let mut input = &bytes[40..end];
    let program = ProgramInfo::get(&mut input).map_err(str::to_owned)?;
    if program != source.info().map_err(|error| error.to_string())? {
        return Err("native eligibility program mismatch".into());
    }
    match input {
        [0] => Ok(Some(ArchiveEligibility::Typed)),
        [1] if program.stage == Stage::Compute => Ok(Some(ArchiveEligibility::Compute)),
        [2] if matches!(
            program.stage,
            Stage::Vertex | Stage::Fragment | Stage::Task | Stage::Mesh
        ) =>
        {
            Ok(Some(ArchiveEligibility::Graphics))
        }
        _ => Err("native eligibility classification/trailing bytes mismatch".into()),
    }
}
