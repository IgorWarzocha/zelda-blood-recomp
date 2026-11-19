//! Checked publication/ingestion of complete production preparation products.
use super::*;

impl Compiler {
    pub(super) fn prepared(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Option<([u8; 32], Arc<Artifact>)>, CompileFailure> {
        let optimize = optimizer::enabled()?;
        let canonical = artifact_store::specialization(source, specialization)?;
        let normal = artifact_store::key(source, &canonical, optimize);
        let large = optimizer::policy::cache_key(&normal);
        let bounded = optimizer::bounded::key(&normal);
        let keys = [large, normal, bounded];
        let variants = if optimize {
            &keys[..]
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
        if canonical.as_ref() != specialization {
            let previous = artifact_store::previous_specialization(source, specialization)?;
            if previous.as_ref() != specialization && previous.as_ref() != canonical.as_ref() {
                if let Some(product) =
                    self.promote_equivalent(source, &previous, &canonical, optimize)?
                {
                    return Ok(Some(product));
                }
            }
            return self.promote_equivalent(source, specialization, &canonical, optimize);
        }
        Ok(None)
    }

    /// Old exact requests retain useful code. Removed inputs never affect
    /// emission, so only copied image/sampler metadata changes, not SPIR-V or its
    /// fingerprint. Publish through the same complete checked artifact store.
    fn promote_equivalent(
        &mut self,
        source: &Source,
        requested: &Specialization,
        canonical: &Specialization,
        optimize: bool,
    ) -> Result<Option<([u8; 32], Arc<Artifact>)>, CompileFailure> {
        let old_normal = artifact_store::key(source, requested, optimize);
        let new_normal = artifact_store::key(source, canonical, optimize);
        let pairs = [
            (
                optimizer::policy::cache_key(&old_normal),
                optimizer::policy::cache_key(&new_normal),
            ),
            (old_normal, new_normal),
        ];
        for (old, new) in pairs.into_iter().skip(usize::from(!optimize)) {
            let artifact = match self.cached_artifact(&old)? {
                Some(artifact) => Some(artifact),
                None => self.stored_artifact(&old, source, optimize && old == old_normal)?,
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
        let mut files = vec![file(root, artifact_store::path(root, &key))?];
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
        let receipt = eligibility::load(&path, &eligibility::key(source), source)
            .map_err(CompileFailure::SourcePersistence)?;
        if receipt.is_some() {
            Ok(vec![file(root, path)?])
        } else {
            Ok(Vec::new())
        }
    }
}

fn file(root: &std::path::Path, path: PathBuf) -> Result<(PathBuf, [u8; 32]), CompileFailure> {
    let bytes = std::fs::read(&path).map_err(|error| {
        CompileFailure::SourcePersistence(format!("prepared file {}: {error}", path.display()))
    })?;
    let relative = path
        .strip_prefix(root)
        .map_err(|error| {
            CompileFailure::SourcePersistence(format!("prepared file escaped root: {error}"))
        })?
        .to_owned();
    Ok((relative, crate::sha256::sha256(&bytes)))
}
