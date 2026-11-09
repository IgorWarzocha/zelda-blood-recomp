//! RomFS reads come from the image, or from an overlay that replaced that file.

use std::fs;

use crate::romfs::{IndexExpectation, LoadError, LoadOptions, Patches, VerifyMode};
use crate::sha256::Sha256;
use crate::test_tmp::Scratch;
use crate::{CallError, DirectoryMode, EntryKind, FsResult, OpenMode};

use super::RomFs;
use super::index::encode;

fn load_image(bytes: &[u8], files: &[(&str, u64, u64)]) -> (Scratch, RomFs) {
    let scratch = Scratch::new();
    let image = scratch.path().join("romfs.bin");
    fs::write(&image, bytes).unwrap();
    let index = encode(files);
    let expected = IndexExpectation {
        digest: Sha256::hash(&index),
        file_count: files.len() as u64,
        image_size: bytes.len() as u64,
        image_digest: Some(Sha256::hash(bytes)),
    };
    let options = LoadOptions::image_only(&index, &image, &expected);
    let mut rom = RomFs::load(&options).unwrap();
    rom.mount("rom").unwrap();
    (scratch, rom)
}

#[test]
fn reads_stop_at_eof_and_reject_writes() {
    let (_scratch, mut rom) = load_image(b"abcdEF", &[("a.txt", 0, 4), ("b/c.txt", 4, 2)]);
    let write = OpenMode::from_bits(OpenMode::READ.bits() | OpenMode::WRITE.bits()).unwrap();
    assert_eq!(
        rom.open("rom:/a.txt", write),
        Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN))
    );
    assert_eq!(
        rom.open("rom:/../a.txt", OpenMode::READ),
        Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
    );
    let handle = rom.open("rom://a.txt", OpenMode::READ).unwrap();
    assert_eq!(rom.size(handle).unwrap(), 4);
    let mut buf = [0u8; 4];
    assert_eq!(rom.read(handle, 1, &mut buf[..2]).unwrap(), 2);
    assert_eq!(&buf[..2], b"bc");
    assert_eq!(rom.read(handle, 4, &mut buf[..1]).unwrap(), 0);
    assert_eq!(
        rom.read(handle, 5, &mut buf[..1]),
        Err(CallError::Guest(FsResult::INVALID))
    );
    rom.close(handle).unwrap();
    assert_eq!(rom.entry_type("rom:/b").unwrap(), EntryKind::Directory);
    let dir = rom
        .open_directory("rom:/", DirectoryMode::FILES | DirectoryMode::DIRECTORIES)
        .unwrap();
    let entries = rom.read_directory(dir, 10).unwrap();
    let names: Vec<_> = entries
        .iter()
        .map(|entry| (entry.kind, std::str::from_utf8(entry.name_bytes()).unwrap()))
        .collect();
    assert_eq!(
        names,
        vec![(EntryKind::Directory, "b"), (EntryKind::File, "a.txt")]
    );
}

#[test]
fn an_overlay_replaces_the_indexed_bytes() {
    let scratch = Scratch::new();
    let image = scratch.path().join("romfs.bin");
    fs::write(&image, b"image").unwrap();
    let index = encode(&[("a.txt", 0, 5)]);
    let overlay = scratch.path().join("patch");
    fs::create_dir_all(overlay.join("a.txt").parent().unwrap()).unwrap();
    fs::write(overlay.join("a.txt"), b"patch").unwrap();
    let manifest = format!(
        "a.txt\t5\t{}\t{}\n",
        crate::sha256::hex(&Sha256::hash(b"patch")),
        crate::sha256::hex(&Sha256::hash(b"image"))
    );
    fs::write(overlay.join("manifest.tsv"), manifest).unwrap();
    let expected = IndexExpectation {
        digest: Sha256::hash(&index),
        file_count: 1,
        image_size: 5,
        image_digest: None,
    };
    let mut options = LoadOptions::image_only(&index, &image, &expected);
    options.patches = Patches::Dir(overlay.as_path());
    let mut rom = RomFs::load(&options).unwrap();
    rom.mount("rom").unwrap();
    let handle = rom.open("rom:/a.txt", OpenMode::READ).unwrap();
    let mut buf = [0u8; 5];
    assert_eq!(rom.read(handle, 0, &mut buf).unwrap(), 5);
    assert_eq!(&buf, b"patch");
}

#[test]
fn a_bad_overlay_digest_refuses_the_load() {
    let scratch = Scratch::new();
    let image = scratch.path().join("romfs.bin");
    fs::write(&image, b"image").unwrap();
    let index = encode(&[("a.txt", 0, 5)]);
    let overlay = scratch.path().join("patch");
    fs::create_dir(&overlay).unwrap();
    fs::write(overlay.join("a.txt"), b"patch").unwrap();
    fs::write(
        overlay.join("manifest.tsv"),
        format!(
            "a.txt\t5\t{}\t{}\n",
            "00".repeat(32),
            crate::sha256::hex(&Sha256::hash(b"image"))
        ),
    )
    .unwrap();
    let expected = IndexExpectation {
        digest: Sha256::hash(&index),
        file_count: 1,
        image_size: 5,
        image_digest: None,
    };
    let mut options = LoadOptions::image_only(&index, &image, &expected);
    options.patches = Patches::Dir(overlay.as_path());
    assert_eq!(RomFs::load(&options).err(), Some(LoadError::OverlayDigest));
}

#[test]
fn full_verify_rejects_a_changed_image() {
    let scratch = Scratch::new();
    let image = scratch.path().join("romfs.bin");
    fs::write(&image, b"image").unwrap();
    let index = encode(&[("a.txt", 0, 5)]);
    let expected = IndexExpectation {
        digest: Sha256::hash(&index),
        file_count: 1,
        image_size: 5,
        image_digest: Some(Sha256::hash(b"image")),
    };
    let mut options = LoadOptions::image_only(&index, &image, &expected);
    options.verify = VerifyMode::Full;
    options.proof_dir = Some(scratch.path());
    RomFs::load(&options).unwrap();
    assert!(scratch.path().join(".romfs-verified-v1").is_file());
    fs::write(&image, b"imago").unwrap();
    assert_eq!(RomFs::load(&options).err(), Some(LoadError::ImageDigest));
}
