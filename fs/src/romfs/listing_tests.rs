//! Directory order and the runtime's 4096-byte prefix buffer.

use std::fs;

use crate::romfs::{IndexExpectation, LoadOptions};
use crate::sha256::Sha256;
use crate::test_tmp::Scratch;
use crate::{CallError, DirectoryMode, EntryKind, FsResult};

use super::index::encode;
use super::{guest_file_size, RomFs};

fn load(bytes: &[u8], files: &[(&[u8], u64, u64)]) -> (Scratch, RomFs) {
    let scratch = Scratch::new();
    let image = scratch.path().join("romfs.bin");
    fs::write(&image, bytes).unwrap();
    let index = encode(files);
    let expected = IndexExpectation {
        digest: Sha256::hash(&index),
        file_count: files.len() as u64,
        image_size: bytes.len() as u64,
        image_digest: None,
    };
    let options = LoadOptions::image_only(&index, &image, &expected);
    let mut rom = RomFs::load(&options).unwrap();
    rom.mount("rom").unwrap();
    (scratch, rom)
}

fn names(rom: &mut RomFs, path: &str) -> Vec<(EntryKind, Vec<u8>, i64)> {
    let dir = rom
        .open_directory(path, DirectoryMode::FILES | DirectoryMode::DIRECTORIES)
        .unwrap();
    rom.read_directory(dir, 16)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.kind, entry.name_bytes().to_vec(), entry.size))
        .collect()
}

#[test]
fn directories_precede_files_in_strcmp_order() {
    let (_scratch, mut rom) = load(
        b"abcd",
        &[
            (&b"B.txt"[..], 0, 1),
            (&b"a.txt"[..], 1, 1),
            (&b"m/x"[..], 2, 2),
        ],
    );
    assert_eq!(
        names(&mut rom, "rom:/"),
        vec![
            (EntryKind::Directory, b"m".to_vec(), 0),
            (EntryKind::File, b"B.txt".to_vec(), 1),
            (EntryKind::File, b"a.txt".to_vec(), 1),
        ]
    );
}

#[test]
fn high_bytes_sort_after_ascii() {
    let (_scratch, mut rom) = load(b"ab", &[(&b"m/a"[..], 0, 1), (&b"\xff/a"[..], 1, 1)]);
    assert_eq!(
        names(&mut rom, "rom:/"),
        vec![
            (EntryKind::Directory, b"m".to_vec(), 0),
            (EntryKind::Directory, b"\xff".to_vec(), 0),
        ]
    );
}

#[test]
fn a_prefix_past_the_runtime_buffer_is_not_a_directory() {
    let allowed = format!("p/{}/f", "c".repeat(4092));
    let rejected = format!("q/{}/f", "c".repeat(4093));
    assert_eq!(allowed.len(), 4096);
    assert_eq!(rejected.len(), 4097);
    let (_scratch, mut rom) = load(
        b"xy",
        &[(allowed.as_bytes(), 0, 1), (rejected.as_bytes(), 1, 1)],
    );
    let open = format!("rom:/{}", &allowed[..allowed.len() - 2]);
    assert_eq!(
        names(&mut rom, &open),
        vec![(EntryKind::File, b"f".to_vec(), 1)]
    );
    let closed = format!("rom:/{}", &rejected[..rejected.len() - 2]);
    assert_eq!(
        rom.entry_type(&closed),
        Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
    );
    assert_eq!(
        rom.open_directory(&closed, DirectoryMode::FILES | DirectoryMode::DIRECTORIES),
        Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
    );
}

#[test]
fn file_sizes_use_the_runtime_int64_cast() {
    assert_eq!(guest_file_size(4), 4);
    assert_eq!(guest_file_size(1u64 << 63), i64::MIN);
}
