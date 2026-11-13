//! Prepare observed requests, not every possible program in the game archives.
use super::*;
use std::path::PathBuf;

pub(in crate::native::replay) struct Plan {
    pub warm: bool,
    pub files: Vec<PathBuf>,
}

impl Plan {
    pub fn inspect(
        root: &Path,
        caps: vk::NativeCapabilities,
        fault: Option<[u8; 32]>,
        compiler: &mut n::Compiler,
        mut progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let recipes = native_shader::recipes::Recipes::open(root)?.take_pending();
        let target = CpuPreparationTarget::from(caps);
        let mut cold = 0;
        for (index, recipe) in recipes.iter().enumerate() {
            let (source, spec) =
                variants::inputs(root, recipe, target, fault).map_err(Error::Unsupported)?;
            if compiler
                .load_prepared(&source, &spec)
                .map_err(|e| Error::Unsupported(e.to_string()))?
                .is_none()
            {
                cold += 1;
            }
            progress(index + 1, recipes.len())?;
        }
        let mut files = Vec::new();
        if cold != 0 {
            for recipe in &recipes {
                files.extend(
                    n::Source::native_files(root, &recipe.identity).map_err(Error::Unsupported)?,
                );
                files.push(recipe.file()?);
            }
            files.sort();
            files.dedup();
        }
        eprintln!(
            "nvn: startup request plan compute={} warm={} cold={cold} archive_sources=not-enumerated; exact current compiler/device/fault artifacts checked, unseen requests compile at live use",
            recipes.len(),
            recipes.len() - cold,
        );
        Ok(Self {
            warm: cold == 0,
            files,
        })
    }
}
