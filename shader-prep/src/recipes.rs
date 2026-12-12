//! Bind archived work to the same recorded compute requests as runtime startup.
use super::*;
use shader::compute_requests as compute;
use std::sync::atomic::AtomicBool;

pub(super) struct Recipe {
    pub identity: [u8; 32],
    spec: n::Specialization,
    payload: Vec<u8>,
    file: PathBuf,
}

impl Recipe {
    pub(super) fn payload(&self) -> Result<Vec<u8>, Error> {
        Ok(self.payload.clone())
    }

    pub(super) fn inputs(
        &self,
        root: &Path,
        target: CpuPreparationTarget,
    ) -> Result<(n::Source, n::Specialization), Error> {
        let source = n::Source::load_native(root, &self.identity)?;
        let spec = self.project(&source, target)?;
        Ok((source, spec))
    }

    pub(super) fn project(
        &self,
        source: &n::Source,
        target: CpuPreparationTarget,
    ) -> Result<n::Specialization, Error> {
        let info = source.info().map_err(|e| e.to_string())?;
        if info.stage != n::Stage::Compute {
            return Err("non-compute source in retained compute request".into());
        }
        target.project_native(
            source,
            self.spec.clone(),
            target.compute_program_subgroup(info.local_size),
            target.sampled_limit,
        )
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
                legacy_storage_array,
            } = compute::load(&root.join(&file))?;
            let name = format!("{:016x}.compute", compute::fingerprint(&payload));
            if file.file_name().is_none_or(|part| part != name.as_str()) {
                return Err(format!(
                    "retained compute request filename mismatch: {}",
                    file.display()
                ));
            }
            if legacy_storage_array {
                return Err(format!(
                    "incompatible legacy storage array: {}",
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

/// Prepare only named retained requests into the normal typed store. Discovery,
/// archive coverage and live pipeline admission are not part of this operation.
pub(super) fn prepare_selected(
    root: &Path,
    files: &[String],
    target: CpuPreparationTarget,
) -> Result<(), Error> {
    if !root.is_absolute()
        || root.file_name().is_none_or(|name| name != "native-source")
        || root.canonicalize().map_err(|e| e.to_string())? != root
    {
        return Err("source_root must name the canonical native-source directory".into());
    }
    let selected: Vec<_> = files
        .iter()
        .map(|file| PathBuf::from(file.as_str()))
        .collect();
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let mut worker = compiler.fork_worker();
    let cancel = AtomicBool::new(false);
    let claims = isolated::RecipeClaims::default();
    for recipe in load(root, Some(&selected))? {
        let artifact = isolated::recipe(root, &recipe, target, &mut worker, &cancel, &claims)?;
        let (source, spec) = recipe.inputs(root, target)?;
        let executable = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
        let (_, record) = worker
            .prepared_record(&source, &spec)
            .map_err(|e| e.to_string())?;
        println!(
            "compute\t{}\t{}\t{}\t{}\t{}",
            recipe.file.display(),
            hex(&recipe.identity),
            hex(&executable),
            hex(&record),
            hex(&artifact.fingerprint),
        );
    }
    Ok(())
}
