//! Checked publication/ingestion of complete production preparation products.
use super::*;

impl Compiler {
    fn prepared(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<Option<([u8; 32], Arc<Artifact>)>, CompileFailure> {
        let optimize = optimizer::enabled()?;
        let normal = artifact_store::key(source, specialization, optimize);
        let large = optimizer::policy::cache_key(&normal);
        for key in [large, normal].into_iter().skip(usize::from(!optimize)) {
            if let Some(artifact) = self.artifacts.get(&key) {
                return Ok(Some((key, artifact)));
            }
            let Some(root) = self.directory.as_ref() else {
                continue;
            };
            let Some(artifact) = artifact_store::load(root, &key, source)
                .map_err(CompileFailure::SourcePersistence)?
            else {
                continue;
            };
            if optimize && key == normal && optimizer::policy::large_cfg(&artifact) {
                continue;
            }
            let artifact = Arc::new(artifact);
            self.artifacts.insert(key, Arc::clone(&artifact));
            return Ok(Some((key, artifact)));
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
