//! Bind archived work to the same recorded compute requests as runtime startup.
use super::*;
use shader::compute_requests as compute;

pub(super) struct Recipe {
    pub identity: [u8; 32],
    spec: n::Specialization,
    payload: Vec<u8>,
    file: PathBuf,
}

impl Recipe {
    pub(super) fn file(&self) -> Result<PathBuf, Error> {
        Ok(self.file.clone())
    }

    pub(super) fn payload(&self) -> Result<Vec<u8>, Error> {
        Ok(self.payload.clone())
    }

    pub(super) fn inputs(
        &self,
        root: &Path,
        target: CpuPreparationTarget,
    ) -> Result<(n::Source, n::Specialization), Error> {
        let source = n::Source::load_native(root, &self.identity)?;
        if source.info().map_err(|e| e.to_string())?.stage != n::Stage::Compute {
            return Err("non-compute source in retained compute request".into());
        }
        let spec = target.project_native(
            &source,
            self.spec.clone(),
            target.compute_subgroup_size,
            target.sampled_limit,
        )?;
        Ok((source, spec))
    }
}

pub(super) fn load(root: &Path, selected: Option<&[PathBuf]>) -> Result<Vec<Recipe>, Error> {
    let mut paths = if let Some(files) = selected {
        files.to_vec()
    } else {
        compute::inventory(root)?
            .into_iter()
            .map(|path| {
                path.strip_prefix(root)
                    .map(Path::to_owned)
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<_, _>>()?
    };
    paths.sort_unstable();
    paths.dedup();
    paths
        .into_iter()
        .map(|file| {
            if file.parent() != Some(Path::new("native-direct")) {
                return Err("invalid retained compute request directory".into());
            }
            let compute::Recipe {
                identity,
                spec,
                payload,
            } = compute::load(&root.join(&file))?;
            let name = format!("{:016x}.compute", compute::fingerprint(&payload));
            if file.file_name().is_none_or(|part| part != name.as_str()) {
                return Err(format!(
                    "retained compute request filename mismatch: {}",
                    file.display()
                ));
            }
            Ok(Recipe {
                identity,
                spec,
                payload,
                file,
            })
        })
        .collect()
}
