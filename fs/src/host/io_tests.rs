//! Directory listings, append checks, cache indexes, and unfollowed links.

use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;

use crate::test_tmp::Scratch;
use crate::{AccountUid, CallError, DirectoryMode, EntryKind, FsResult, OpenMode};

use super::HostFs;

fn host(scratch: &Scratch) -> HostFs {
    let mut host = HostFs::default();
    host.set_profile(scratch.path()).unwrap();
    host.set_account(AccountUid { low: 3, high: 4 }).unwrap();
    host.mount_temporary("temp").unwrap();
    host
}

#[test]
fn append_is_required_to_grow_a_file() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    host.create_file("temp:/a", 1).unwrap();
    let write = OpenMode::from_bits(OpenMode::WRITE.bits()).unwrap();
    let handle = host.open_file("temp:/a", write).unwrap();
    assert_eq!(
        host.write(handle, 1, b"x", crate::WriteOption::from_bits(0)),
        Err(CallError::Guest(FsResult::APPEND_REQUIRED))
    );
    assert_eq!(
        host.read(handle, 8, &mut [0u8; 2]),
        Err(CallError::Guest(FsResult::OPEN_MODE))
    );
}

#[test]
fn create_file_checks_the_path_before_the_size() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    assert_eq!(
        host.create_file("temp:file", -1),
        Err(CallError::Guest(FsResult::INVALID_PATH))
    );
    assert_eq!(
        host.create_file("temp:/../x", -1),
        Err(CallError::Guest(FsResult::INVALID_PATH))
    );
    assert_eq!(
        host.create_file("temp:/a", -1),
        Err(CallError::Guest(FsResult::INVALID_ARGUMENT))
    );
    assert_eq!(
        host.open_file("temp:/a", OpenMode::READ),
        Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
    );
}

#[test]
fn directory_reads_honor_the_cursor_and_the_mode() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    host.create_directory("temp:/d").unwrap();
    host.create_file("temp:/d/f", 4).unwrap();
    host.create_directory("temp:/d/sub").unwrap();
    let both = DirectoryMode::FILES | DirectoryMode::DIRECTORIES;
    let handle = host.open_directory("temp:/d", both).unwrap();
    assert_eq!(host.directory_count(handle).unwrap(), 2);
    assert_eq!(host.read_directory(handle, 1).unwrap().len(), 1);
    assert_eq!(host.read_directory(handle, 10).unwrap().len(), 1);
    assert!(host.read_directory(handle, 10).unwrap().is_empty());
    host.close_directory(handle).unwrap();
    let files = host
        .open_directory("temp:/d", DirectoryMode::FILES)
        .unwrap();
    assert_eq!(host.directory_count(files).unwrap(), 1);
}

#[test]
fn directory_snapshot_lists_a_symlink_as_a_sizeless_file() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    host.create_directory("temp:/d").unwrap();
    host.create_file("temp:/d/f", 4).unwrap();
    host.create_directory("temp:/d/sub").unwrap();
    symlink("somewhere", scratch.path().join("temp/d/link")).unwrap();
    let files = host
        .open_directory("temp:/d", DirectoryMode::FILES)
        .unwrap();
    let mut listed = host.read_directory(files, 10).unwrap();
    listed.sort_by(|left, right| left.name_bytes().cmp(right.name_bytes()));
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].name_bytes(), b"f");
    assert_eq!(listed[0].kind, EntryKind::File);
    assert_eq!(listed[0].size, 4);
    assert_eq!(listed[1].name_bytes(), b"link");
    assert_eq!(listed[1].kind, EntryKind::File);
    assert_eq!(listed[1].size, 0);
    host.close_directory(files).unwrap();
    let dirs = host
        .open_directory("temp:/d", DirectoryMode::DIRECTORIES)
        .unwrap();
    let found = host.read_directory(dirs, 10).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name_bytes(), b"sub");
    assert_eq!(found[0].kind, EntryKind::Directory);
    assert_eq!(found[0].size, 0);
}

#[test]
fn a_socket_is_not_an_openable_file() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    UnixListener::bind(scratch.path().join("temp/sock")).unwrap();
    assert_eq!(host.entry_type("temp:/sock").unwrap(), EntryKind::File);
    assert_eq!(
        host.open_file("temp:/sock", OpenMode::READ),
        Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
    );
}

#[test]
fn recursive_delete_unlinks_a_symlink_and_leaves_its_target() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    let outside = scratch.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), b"safe").unwrap();
    host.create_directory("temp:/sub").unwrap();
    symlink(&outside, scratch.path().join("temp/sub/link")).unwrap();
    host.create_file("temp:/sub/f", 1).unwrap();
    host.delete_directory_recursively("temp:/sub").unwrap();
    assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"safe");
    assert!(!scratch.path().join("temp/sub").exists());
}

#[test]
fn cache_lists_report_numeric_directories() {
    let scratch = Scratch::new();
    let mut host = host(&scratch);
    assert_eq!(
        host.create_cache(-1, 0, 0),
        Err(CallError::Guest(FsResult::INVALID_ARGUMENT))
    );
    host.create_cache(2, 0, 0).unwrap();
    host.create_cache(10, 0, 0).unwrap();
    assert_eq!(
        host.create_cache(2, 0, 0),
        Err(CallError::Guest(FsResult::ALREADY_EXISTS))
    );
    let handle = host.open_cache_list().unwrap();
    let mut indexes: Vec<_> = host
        .read_cache_list(handle, 10)
        .unwrap()
        .into_iter()
        .map(|info| info.index)
        .collect();
    indexes.sort();
    assert_eq!(indexes, vec![2, 10]);
    host.close_cache_list(handle).unwrap();
    host.delete_cache(2).unwrap();
    assert_eq!(
        host.mount_cache("c", 2),
        Err(CallError::Guest(FsResult::TARGET_NOT_FOUND))
    );
    host.mount_cache("c", 10).unwrap();
    assert!(host.delete_cache(99).is_ok());
    assert!(host.delete_cache(-1).is_ok());
    assert_eq!(
        host.mount_cache("missing", -1),
        Err(CallError::Guest(FsResult::TARGET_NOT_FOUND))
    );
}
