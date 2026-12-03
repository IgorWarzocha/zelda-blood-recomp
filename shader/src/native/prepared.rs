//! Checked publication/ingestion of complete production preparation products.
use super::preparation::product_files::{self, Kind};
use super::*;

/// Immutable compiler demand. The live declaration stays exact while its
/// canonical executable and optimizer variants are chosen once by this owner.
pub struct ExecutableRequest {
    source: Arc<Source>,
    exact: Specialization,
    canonical: Option<Specialization>,
    keys: Keys,
}

pub(super) struct Keys {
    pub normal: [u8; 32],
    pub large: [u8; 32],
    pub bounded: [u8; 32],
}

impl Keys {
    pub(super) fn new(source: &Source, canonical: &Specialization) -> Result<Self, CompileFailure> {
        optimizer::verify()?;
        let normal = artifact_store::key(source, canonical);
        Ok(Self {
            normal,
            large: optimizer::policy::cache_key(&normal),
            bounded: optimizer::bounded::key(&normal),
        })
    }
}

impl ExecutableRequest {
    pub fn new(source: Arc<Source>, exact: Specialization) -> Result<Self, CompileFailure> {
        use std::borrow::Cow;
        let canonical = match artifact_store::specialization(&source, &exact)? {
            Cow::Borrowed(_) => None,
            Cow::Owned(canonical) => Some(canonical),
        };
        let keys = Keys::new(&source, canonical.as_ref().unwrap_or(&exact))?;
        Ok(Self {
            source,
            exact,
            canonical,
            keys,
        })
    }

    pub fn identity(&self) -> [u8; 32] {
        self.keys.normal
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    pub fn specialization(&self) -> &Specialization {
        &self.exact
    }

    pub(super) fn canonical(&self) -> &Specialization {
        self.canonical.as_ref().unwrap_or(&self.exact)
    }

    pub(super) fn keys(&self) -> &Keys {
        &self.keys
    }
}

impl Compiler {
    pub(super) fn prepared(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Option<([u8; 32], Arc<Artifact>)>, CompileFailure> {
        let canonical = artifact_store::specialization(source, specialization)?;
        let keys = Keys::new(source, &canonical)?;
        self.prepared_keys(source, specialization, &canonical, &keys)
    }

    pub(super) fn prepared_keys(
        &mut self,
        source: &Source,
        specialization: &Specialization,
        canonical: &Specialization,
        policy: &Keys,
    ) -> Result<Option<([u8; 32], Arc<Artifact>)>, CompileFailure> {
        let Keys {
            normal,
            large,
            bounded,
        } = *policy;
        let optimize = optimizer::mode().uses_optimizer();
        let variants: &[[u8; 32]] = if optimize {
            &[large, normal, bounded]
        } else {
            std::slice::from_ref(&normal)
        };
        for &key in variants {
            if let Some(artifact) = self.cached_artifact(&key)? {
                return Ok(Some((key, artifact)));
            }
        }
        for &key in variants {
            let Some(artifact) = self.stored_artifact(&key, source, optimize && key == normal)?
            else {
                continue;
            };
            return Ok(Some((key, artifact)));
        }
        if canonical != specialization {
            let previous = artifact_store::previous_specialization(source, specialization)?;
            if previous.as_ref() != specialization && previous.as_ref() != canonical {
                if let Some(product) = self.promote_equivalent(source, &previous, canonical)? {
                    return Ok(Some(product));
                }
            }
            return self.promote_equivalent(source, specialization, canonical);
        }
        Ok(None)
    }

    /// Ingest only the checked artifact selected by this executable demand.
    pub fn load_executable(
        &mut self,
        request: &ExecutableRequest,
    ) -> Result<Option<(super::cache::ArtifactUse, Arc<Artifact>)>, CompileFailure> {
        Ok(self
            .prepared_keys(
                request.source(),
                request.specialization(),
                request.canonical(),
                request.keys(),
            )?
            .map(|(key, artifact)| (super::cache::ArtifactUse(key), artifact)))
    }

    /// Old exact requests retain useful code. Removed inputs never affect
    /// emission, so only copied image/sampler metadata changes, not SPIR-V or its
    /// fingerprint. Publish through the same complete checked artifact store.
    fn promote_equivalent(
        &mut self,
        source: &Source,
        requested: &Specialization,
        canonical: &Specialization,
    ) -> Result<Option<([u8; 32], Arc<Artifact>)>, CompileFailure> {
        let old_normal = artifact_store::key(source, requested);
        let new_normal = artifact_store::key(source, canonical);
        let pairs = [
            (
                optimizer::policy::cache_key(&old_normal),
                optimizer::policy::cache_key(&new_normal),
            ),
            (old_normal, new_normal),
        ];
        for (old, new) in pairs {
            let artifact = match self.cached_artifact(&old)? {
                Some(artifact) => Some(artifact),
                None => self.stored_artifact(&old, source, old == old_normal)?,
            };
            let Some(artifact) = artifact else {
                continue;
            };
            if artifact.interface.images != requested.images
                || artifact.interface.samplers != requested.samplers
            {
                return Err(CompileFailure::SourcePersistence(
                    "legacy exact artifact disagrees with its typed request".into(),
                ));
            }
            let mut artifact = Arc::unwrap_or_clone(artifact);
            artifact.interface.images.clone_from(&canonical.images);
            artifact.interface.samplers.clone_from(&canonical.samplers);
            if let Some(root) = &self.directory {
                artifact_store::remember(root, &new, &artifact)
                    .map_err(CompileFailure::SourcePersistence)?;
            }
            let artifact = self.publish_artifact(new, Arc::new(artifact))?;
            return Ok(Some((new, artifact)));
        }
        Ok(None)
    }

    /// Never emits code or repairs a corrupt remote product by compiling locally.
    pub fn load_prepared(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Option<Arc<Artifact>>, CompileFailure> {
        Ok(self
            .prepared(source, specialization)?
            .map(|(_, artifact)| artifact))
    }

    /// Name the validated ordinary store record, including its effective policy.
    pub fn prepared_record(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<(PathBuf, [u8; 32]), CompileFailure> {
        let Some((key, _artifact)) = self.prepared(source, specialization)? else {
            return Err(CompileFailure::SourcePersistence(
                "complete prepared artifact record is absent".into(),
            ));
        };
        let root = self.directory.clone().ok_or_else(|| {
            CompileFailure::SourcePersistence("preparation source directory missing".into())
        })?;
        Ok((root, key))
    }

    /// Complete store files, relative to this compiler's native-source root.
    pub fn prepared_files(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Vec<(PathBuf, [u8; 32])>, CompileFailure> {
        let Some((key, _)) = self.prepared(source, specialization)? else {
            return Err(CompileFailure::SourcePersistence(
                "prepared artifact missing".into(),
            ));
        };
        let root = self.directory.as_ref().ok_or_else(|| {
            CompileFailure::SourcePersistence("preparation source directory missing".into())
        })?;
        let path = artifact_store::path(root, &key);
        let bytes = product_files::read(root, &path, Kind::Artifact, &key)
            .map_err(CompileFailure::SourcePersistence)?
            .ok_or_else(|| {
                CompileFailure::SourcePersistence("prepared artifact missing from its store".into())
            })?;
        let mut files = vec![file(root, path, &bytes)?];
        files.extend(self.prepared_eligibility_files(source)?);
        Ok(files)
    }

    pub fn prepared_eligibility_files(
        &self,
        source: &Source,
    ) -> Result<Vec<(PathBuf, [u8; 32])>, CompileFailure> {
        let root = self.directory.as_ref().ok_or_else(|| {
            CompileFailure::SourcePersistence("preparation source directory missing".into())
        })?;
        let path = eligibility::path(root, source);
        let key = eligibility::key(source);
        let Some(bytes) = product_files::read(root, &path, Kind::Eligibility, &key)
            .map_err(CompileFailure::SourcePersistence)?
        else {
            return Ok(Vec::new());
        };
        eligibility::decode(&bytes, &key, source).map_err(CompileFailure::SourcePersistence)?;
        Ok(vec![file(root, path, &bytes)?])
    }
}

fn file(
    root: &std::path::Path,
    path: PathBuf,
    bytes: &[u8],
) -> Result<(PathBuf, [u8; 32]), CompileFailure> {
    let relative = path
        .strip_prefix(root)
        .map_err(|error| {
            CompileFailure::SourcePersistence(format!("prepared file escaped root: {error}"))
        })?
        .to_owned();
    Ok((relative, crate::sha256::sha256(bytes)))
}
