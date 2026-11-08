//! Profile setup stays idle until a valid storage mount, then save commits are visible.

use crate::test_tmp::Scratch;
use crate::{AccountUid, ApplicationId, CallError, FsResult, OpenMode, APPLICATION_ID};

use super::HostFs;

fn uid() -> AccountUid {
    AccountUid { low: 1, high: 2 }
}

#[test]
fn rejected_calls_do_not_create_the_profile() {
    let scratch = Scratch::new();
    let mut host = HostFs::default();
    host.set_profile(scratch.path()).unwrap();
    host.set_account(uid()).unwrap();
    assert!(!scratch.path().join("save").exists());
    assert_eq!(
        host.mount_save("", uid()),
        Err(CallError::Guest(FsResult::INVALID_ARGUMENT))
    );
    assert_eq!(
        host.save_data_exists(ApplicationId(1), uid()).unwrap(),
        false
    );
    assert!(!scratch.path().join("save").exists());
    assert!(host.save_data_exists(APPLICATION_ID, uid()).unwrap());
    assert!(scratch.path().join("save").is_dir());
}

#[test]
fn a_save_commit_is_what_the_read_only_mount_reads() {
    let scratch = Scratch::new();
    let mut host = HostFs::default();
    host.set_profile(scratch.path()).unwrap();
    host.set_account(uid()).unwrap();
    std::fs::create_dir_all(scratch.path().join("temp")).unwrap();
    std::fs::write(scratch.path().join("temp/old"), b"gone").unwrap();
    host.mount_temporary("temp").unwrap();
    assert!(!scratch.path().join("temp/old").exists());
    host.mount_save("save", uid()).unwrap();
    assert_eq!(
        host.mount_save("save", uid()),
        Err(CallError::Guest(FsResult::ALREADY_EXISTS))
    );
    host.mount_rom("rom").unwrap();
    host.mount_rom("rom").unwrap();
    assert_eq!(host.rom_prefix("rom:/a"), Some("rom"));
    assert_eq!(
        host.open_file("rom:/a", OpenMode::READ),
        Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN))
    );
    host.create_directory("save:/slot").unwrap();
    host.create_file("save:/slot/a", 2).unwrap();
    let mode = OpenMode::from_bits(OpenMode::READ.bits() | OpenMode::WRITE.bits()).unwrap();
    let handle = host.open_file("save:/slot/a", mode).unwrap();
    host.write(handle, 0, b"hi", crate::WriteOption::FLUSH)
        .unwrap();
    host.close_file(handle).unwrap();
    host.commit("save").unwrap();
    host.mount_save_read_only("ro", APPLICATION_ID, uid())
        .unwrap();
    let handle = host.open_file("ro:/slot/a", OpenMode::READ).unwrap();
    let mut buf = [0u8; 2];
    assert_eq!(host.read(handle, 0, &mut buf).unwrap(), 2);
    assert_eq!(&buf, b"hi");
    let write = OpenMode::from_bits(OpenMode::WRITE.bits() | OpenMode::APPEND.bits()).unwrap();
    assert_eq!(
        host.open_file("ro:/slot/a", write),
        Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN))
    );
}

#[test]
fn unmount_discards_uncommitted_save_files() {
    let scratch = Scratch::new();
    let mut host = HostFs::default();
    host.set_profile(scratch.path()).unwrap();
    host.set_account(uid()).unwrap();
    host.mount_save("save", uid()).unwrap();
    host.create_file("save:/note", 4).unwrap();
    let mode = OpenMode::from_bits(OpenMode::READ.bits() | OpenMode::WRITE.bits()).unwrap();
    let handle = host.open_file("save:/note", mode).unwrap();
    host.write(handle, 0, b"temp", crate::WriteOption::from_bits(0))
        .unwrap();
    host.close_file(handle).unwrap();
    host.unmount("save").unwrap();
    host.mount_save("save", uid()).unwrap();
    assert_eq!(
        host.open_file("save:/note", OpenMode::READ),
        Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
    );
}
