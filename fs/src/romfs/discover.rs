//! Which overlay directories to try. This only checks that a manifest exists.

use std::path::{Path, PathBuf};

use super::options::{LoadOptions, Patches};

pub(crate) struct Plan {
    pub xbox_ready: bool,
    pub xbox: Option<PathBuf>,
    pub patches: Option<PathBuf>,
    pub fallback: Option<PathBuf>,
    pub mods: Option<PathBuf>,
}

pub(crate) fn plan(options: &LoadOptions<'_>) -> Plan {
    let xbox_ready = options
        .index_dir
        .is_some_and(|dir| manifest(&dir.join("romfs-patches-xbox")));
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
        if manifest(&wide) {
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
    let fallback = manifest(&fallback_dir).then_some(fallback_dir);
    Plan {
        xbox_ready,
        xbox,
        patches: None,
        fallback,
        mods,
    }
}

fn manifest(dir: &Path) -> bool {
    dir.join("manifest.tsv").is_file()
}
