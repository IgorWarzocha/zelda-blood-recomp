//! Guest path checks. These do not touch the filesystem.

use std::path::PathBuf;

use crate::FsResult;

use super::path::{path_component_ok, resolve_host_path, rom_prefix, Mount, MountKind, MountName};
use super::PATH_CAP;

fn mount(name: &str, kind: MountKind, root: &str) -> Mount {
    Mount {
        kind,
        name: MountName::parse(name).unwrap(),
        root: PathBuf::from(root),
    }
}

#[test]
fn host_paths_stay_inside_the_mount() {
    let mounts = [mount("save", MountKind::Save, "/profile/save-tx/work")];
    assert_eq!(
        resolve_host_path(&mounts, "save:/slot/file").unwrap(),
        (
            MountKind::Save,
            PathBuf::from("/profile/save-tx/work/slot/file")
        )
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:/").unwrap().1,
        PathBuf::from("/profile/save-tx/work")
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:/a/").unwrap().1,
        PathBuf::from("/profile/save-tx/work/a")
    );
    assert_eq!(
        resolve_host_path(&mounts, "missing:/a"),
        Err(FsResult::PATH_NOT_FOUND)
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:file"),
        Err(FsResult::INVALID_PATH)
    );
    assert_eq!(
        resolve_host_path(&mounts, "save://a"),
        Err(FsResult::INVALID_PATH)
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:/../a"),
        Err(FsResult::INVALID_PATH)
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:/a./b"),
        Err(FsResult::INVALID_PATH)
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:/a\\b"),
        Err(FsResult::INVALID_PATH)
    );
    assert_eq!(
        resolve_host_path(&mounts, "save:/a:b"),
        Err(FsResult::INVALID_PATH)
    );
    assert!(!path_component_ok("name "));
    assert!(path_component_ok("name"));
    let at_cap = format!("/{}", "p".repeat(PATH_CAP - 2));
    assert_eq!(at_cap.len(), PATH_CAP - 1);
    let long = [mount("save", MountKind::Save, &at_cap)];
    assert_eq!(
        resolve_host_path(&long, "save:/"),
        Err(FsResult::INVALID_PATH)
    );
    let under = format!("/{}", "p".repeat(PATH_CAP - 3));
    let fits = [mount("save", MountKind::Save, &under)];
    assert_eq!(
        resolve_host_path(&fits, "save:/").unwrap().1,
        PathBuf::from(&under)
    );
}

#[test]
fn rom_alias_is_not_a_host_directory() {
    let mounts = [mount("rom", MountKind::Rom, "")];
    assert_eq!(rom_prefix(&mounts, "rom:/a/b"), Some("rom"));
    assert_eq!(rom_prefix(&mounts, "rom:a"), Some("rom"));
    assert_eq!(rom_prefix(&mounts, "other:/a"), None);
    assert_eq!(
        resolve_host_path(&mounts, "rom:/a/b"),
        Err(FsResult::UNSUPPORTED_OPEN)
    );
}
