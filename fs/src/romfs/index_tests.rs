//! Index bytes are rejected when the digest, magic, or sort order is wrong.

use crate::romfs::{IndexExpectation, LoadError};
use crate::sha256::Sha256;

use super::index::encode;
use super::index::parse;

fn expect(bytes: &[u8], files: u64, image: u64) -> IndexExpectation {
    IndexExpectation {
        digest: Sha256::hash(bytes),
        file_count: files,
        image_size: image,
        image_digest: None,
    }
}

#[test]
fn a_sorted_index_round_trips() {
    let bytes = encode(&[("a.txt", 0, 4), ("b/c.txt", 4, 2)]);
    let index = parse(&bytes, &expect(&bytes, 2, 6)).unwrap();
    assert_eq!(index.name(0), b"a.txt");
    assert_eq!(index.row(1).offset, 4);
    assert_eq!(index.find("b/c.txt"), Some(1));
    assert_eq!(index.find("missing"), None);
}

#[test]
fn a_flipped_digest_is_rejected() {
    let bytes = encode(&[("a.txt", 0, 1)]);
    let mut expected = expect(&bytes, 1, 1);
    expected.digest[0] ^= 1;
    assert_eq!(parse(&bytes, &expected), Err(LoadError::IndexDigest));
}

#[test]
fn a_bad_magic_with_its_own_digest_is_rejected() {
    let mut bytes = encode(&[("a.txt", 0, 1)]);
    bytes[0] = b'X';
    assert_eq!(
        parse(&bytes, &expect(&bytes, 1, 1)),
        Err(LoadError::IndexFormat)
    );
}

#[test]
fn unsorted_paths_are_rejected() {
    let bytes = encode(&[("b", 0, 1), ("a", 1, 1)]);
    assert_eq!(
        parse(&bytes, &expect(&bytes, 2, 2)),
        Err(LoadError::IndexLayout)
    );
}

#[test]
fn names_compare_as_unsigned_bytes() {
    let bytes = encode(&[(&b"a"[..], 0, 1), (&b"\xff"[..], 1, 1)]);
    let index = parse(&bytes, &expect(&bytes, 2, 2)).unwrap();
    assert_eq!(index.name(0), b"a");
    assert_eq!(index.name(1), b"\xff");
    assert_eq!(index.find("a"), Some(0));
}

#[test]
fn a_file_past_the_image_is_rejected() {
    let bytes = encode(&[("a.txt", 0, 2)]);
    assert_eq!(
        parse(&bytes, &expect(&bytes, 1, 1)),
        Err(LoadError::IndexLayout)
    );
}

#[test]
fn a_name_past_the_string_table_is_rejected() {
    let mut bytes = encode(&[("a.txt", 0, 1)]);
    bytes[40..44].copy_from_slice(&50u32.to_le_bytes());
    assert_eq!(
        parse(&bytes, &expect(&bytes, 1, 1)),
        Err(LoadError::IndexLayout)
    );
}
