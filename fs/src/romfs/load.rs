//! Open an index and image, then attach the overlay directories.

use std::fs::File;
use std::path::{Path, PathBuf};

use super::RomFs;
use super::error::LoadError;
use super::index;
use super::manifest;
use super::options::{LoadOptions, Patches};
use super::overlay;

impl RomFs {
    pub fn load(options: &LoadOptions<'_>) -> Result<Self, LoadError> {
        let index = index::parse(options.index, options.expected)?;
        let image = open_image(options.image, options.expected.image_size)?;
        let plan = plan(options);
        let mut drafts = Vec::new();
        let mut xbox_active = false;
        if plan.patches.is_none() {
            if let Some(dir) = &plan.xbox {
                xbox_active = manifest::apply(dir, true, &index, &mut drafts)?;
            }
        }
        if let Some(dir) = plan.patches.as_ref().or(if xbox_active {
            None
        } else {
            plan.fallback.as_ref()
        }) {
            manifest::apply(dir, false, &index, &mut drafts)?;
        }
        if let Some(dir) = &plan.mods {
            manifest::apply(dir, false, &index, &mut drafts)?;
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

// Discovery checks for manifests, without reading them until load applies the plan.
struct Plan {
    xbox_ready: bool,
    xbox: Option<PathBuf>,
    patches: Option<PathBuf>,
    fallback: Option<PathBuf>,
    mods: Option<PathBuf>,
}

fn plan(options: &LoadOptions<'_>) -> Plan {
    let xbox_ready = options
        .index_dir
        .is_some_and(|dir| has_manifest(&dir.join("romfs-patches-xbox")));
    let mods = options.mods.map(Path::to_path_buf);
    match options.patches {
        Patches::Disabled => Plan {
            xbox_ready,
            xbox: None,
            patches: None,
            fallback: None,
            mods,
        },
        Patches::Dir(dir) => Plan {
            xbox_ready,
            xbox: None,
            patches: Some(dir.to_path_buf()),
            fallback: None,
            mods,
        },
        Patches::Unset => unset(options, xbox_ready, mods),
    }
}

fn unset(options: &LoadOptions<'_>, xbox_ready: bool, mods: Option<PathBuf>) -> Plan {
    let Some(index_dir) = options.index_dir else {
        return Plan {
            xbox_ready: false,
            xbox: None,
            patches: None,
            fallback: None,
            mods,
        };
    };
    if let Some((width, height)) = options.wide {
        let wide = index_dir.join(format!("romfs-patches-{width}x{height}"));
        if has_manifest(&wide) {
            return Plan {
                xbox_ready,
                xbox: None,
                patches: Some(wide),
                fallback: None,
                mods,
            };
        }
    }
    let xbox = (options.want_xbox && xbox_ready).then(|| index_dir.join("romfs-patches-xbox"));
    let fallback_dir = index_dir.join("romfs-patches");
    let fallback = has_manifest(&fallback_dir).then_some(fallback_dir);
    Plan {
        xbox_ready,
        xbox,
        patches: None,
        fallback,
        mods,
    }
}

fn has_manifest(dir: &Path) -> bool {
    dir.join("manifest.tsv").is_file()
}
