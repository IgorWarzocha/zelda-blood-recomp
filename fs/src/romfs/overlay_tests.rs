//! Overlay bytes, identity, and the lowercase manifest hash.

use std::fs;

use crate::romfs::{IndexExpectation, LoadError, LoadOptions, Patches};
use crate::sha256::Sha256;
use crate::test_tmp::Scratch;
use crate::{CallError, DirectoryMode, EntryKind, OpenMode};

use super::index::encode;
use super::RomFs;

fn load_patch(
    manifest: &str,
    image: &[u8],
    files: &[(&str, &[u8])],
) -> (Scratch, Result<RomFs, LoadError>) {
    let scratch = Scratch::new();
    let image_path = scratch.path().join("romfs.bin");
    fs::write(&image_path, image).unwrap();
    let index = encode(&[("a.txt", 0, image.len() as u64)]);
    let overlay = scratch.path().join("patch");
    fs::create_dir(&overlay).unwrap();
    for (name, bytes) in files {
        fs::write(overlay.join(name), bytes).unwrap();
    }
    fs::write(overlay.join("manifest.tsv"), manifest).unwrap();
    let expected = IndexExpectation {
        digest: Sha256::hash(&index),
        file_count: 1,
        image_size: image.len() as u64,
        image_digest: None,
    };
    let mut options = LoadOptions::image_only(&index, &image_path, &expected);
    options.patches = Patches::Dir(overlay.as_path());
    let loaded = RomFs::load(&options);
    (scratch, loaded)
}

#[test]
fn an_overlay_size_replaces_the_index_size() {
    let manifest = format!(
        "a.txt\t2\t{}\t{}\n",
        crate::sha256::hex(&Sha256::hash(b"ZZ")),
        crate::sha256::hex(&Sha256::hash(b"image"))
    );
    let (scratch, loaded) = load_patch(&manifest, b"image", &[("a.txt", b"ZZ")]);
    let mut rom = loaded.unwrap();
    rom.mount("rom").unwrap();
    let dir = rom.open_directory("rom:/", DirectoryMode::FILES).unwrap();
    let listed: Vec<_> = rom
        .read_directory(dir, 4)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.kind, entry.name_bytes().to_vec(), entry.size))
        .collect();
    assert_eq!(listed, vec![(EntryKind::File, b"a.txt".to_vec(), 2)]);
    drop(scratch);
}

#[test]
fn an_added_file_is_read_from_its_overlay() {
    let manifest = format!(
        "extra.txt\t4\t{}\t-\n",
        crate::sha256::hex(&Sha256::hash(b"NEW!"))
    );
    let (scratch, loaded) = load_patch(&manifest, b"image", &[("extra.txt", b"NEW!")]);
    let mut rom = loaded.unwrap();
    rom.mount("rom").unwrap();
    let handle = rom.open("rom:/extra.txt", OpenMode::READ).unwrap();
    let mut buf = [0u8; 4];
    assert_eq!(rom.read(handle, 0, &mut buf).unwrap(), 4);
    assert_eq!(&buf, b"NEW!");
    let dir = rom.open_directory("rom:/", DirectoryMode::FILES).unwrap();
    let listed: Vec<_> = rom
        .read_directory(dir, 8)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.kind, entry.name_bytes().to_vec(), entry.size))
        .collect();
    assert_eq!(
        listed,
        vec![
            (EntryKind::File, b"a.txt".to_vec(), 5),
            (EntryKind::File, b"extra.txt".to_vec(), 4),
        ]
    );
    drop(scratch);
}

#[test]
fn a_changed_overlay_is_refused_at_open() {
    let manifest = format!(
        "a.txt\t5\t{}\t{}\n",
        crate::sha256::hex(&Sha256::hash(b"patch")),
        crate::sha256::hex(&Sha256::hash(b"image"))
    );
    let (scratch, loaded) = load_patch(&manifest, b"image", &[("a.txt", b"patch")]);
    let mut rom = loaded.unwrap();
    rom.mount("rom").unwrap();
    let file = scratch.path().join("patch/a.txt");
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"other").unwrap();
    assert_eq!(
        rom.open("rom:/a.txt", OpenMode::READ),
        Err(CallError::Host(crate::HostFault::OverlayChanged))
    );
}

#[test]
fn an_uppercase_overlay_hash_is_rejected() {
    let mut digest = crate::sha256::hex(&Sha256::hash(b"patch"));
    digest.replace_range(0..1, "A");
    let manifest = format!(
        "a.txt\t5\t{digest}\t{}\n",
        crate::sha256::hex(&Sha256::hash(b"image"))
    );
    let (_scratch, loaded) = load_patch(&manifest, b"image", &[("a.txt", b"patch")]);
    assert_eq!(loaded.err(), Some(LoadError::Manifest));
}
