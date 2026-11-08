//! Open an index and image, then attach the overlay directories.

use std::fs::File;
use std::path::Path;

use super::discover;
use super::error::LoadError;
use super::index;
use super::manifest;
use super::options::{LoadOptions, VerifyMode};
use super::overlay;
use super::proof;
use super::RomFs;

impl RomFs {
    pub fn load(options: &LoadOptions<'_>) -> Result<Self, LoadError> {
        let index = index::parse(options.index, options.expected)?;
        let image = open_image(options.image, options.expected.image_size)?;
        if options.verify != VerifyMode::Off {
            let digest = options
                .expected
                .image_digest
                .ok_or(LoadError::ImageDigest)?;
            proof::verify(
                &image,
                options.expected.image_size,
                digest,
                options.verify,
                options.proof_dir.or(options.index_dir),
            )?;
        }
        let plan = discover::plan(options);
        let mut drafts = Vec::new();
        let mut xbox_active = false;
        if plan.patches.is_none() {
            if let Some(dir) = &plan.xbox {
                xbox_active = manifest::apply(dir, true, &index, &image, &mut drafts)?;
            }
        }
        if let Some(dir) = plan.patches.as_ref().or(if xbox_active {
            None
        } else {
            plan.fallback.as_ref()
        }) {
            manifest::apply(dir, false, &index, &image, &mut drafts)?;
        }
        if let Some(dir) = &plan.mods {
            manifest::apply(dir, false, &index, &image, &mut drafts)?;
        }
        let (overlays, added) = overlay::finish(drafts, index.file_count())?;
        let mut rom = RomFs::default();
        rom.index = Some(index);
        rom.image = Some(image);
        rom.image_path = options.image.to_str().map(str::to_owned);
        rom.overlays = overlays;
        rom.added = added;
        rom.xbox_prompts_ready = plan.xbox_ready;
        rom.xbox_prompts_active = xbox_active;
        Ok(rom)
    }
}

fn open_image(path: &Path, image_size: u64) -> Result<File, LoadError> {
    let file = File::open(path).map_err(|_| LoadError::ImageMissing)?;
    let meta = file.metadata().map_err(|_| LoadError::ImageMissing)?;
    if !meta.is_file() {
        return Err(LoadError::ImageMissing);
    }
    if meta.len() != image_size {
        return Err(LoadError::ImageSize);
    }
    Ok(file)
}
