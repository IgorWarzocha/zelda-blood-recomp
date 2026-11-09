use super::linked::{self, HashKind, Spec};
use super::nso_file::{self, Payload};
use super::{Scratch, load_one};
use crate::LoadError;

fn expect(bytes: &[u8], size: u64) -> LoadError {
    let scratch = Scratch::new("file");
    scratch.write("main", bytes);
    load_one(scratch.path(), size).expect_err("rejected file")
}

fn zeros(len: usize) -> Vec<u8> {
    vec![0; len]
}

#[test]
fn a_missing_file_is_a_read_error() {
    let scratch = Scratch::new("missing");
    let err = load_one(scratch.path(), 0x2000).expect_err("missing");
    assert!(matches!(err, LoadError::Read { .. }));
}

#[test]
fn a_short_file_is_truncated() {
    assert!(matches!(
        expect(&[0; 16], 0x2000),
        LoadError::Truncated { .. }
    ));
}

#[test]
fn a_header_without_nso0_is_rejected() {
    assert!(matches!(
        expect(&zeros(0x100), 0x2000),
        LoadError::NotNso { .. }
    ));
}

#[test]
fn a_file_past_the_read_limit_is_rejected() {
    let len = (0x2000 * 2 + (1 << 20) + 1) as usize;
    assert!(matches!(
        expect(&zeros(len), 0x2000),
        LoadError::TooLarge { .. }
    ));
}

#[test]
fn a_segment_stored_past_the_file_is_rejected() {
    let mut raw = zeros(0x100);
    raw[..4].copy_from_slice(b"NSO0");
    nso_file::put_u32(&mut raw, 0x10, 0x200);
    nso_file::put_u32(&mut raw, 0x18, 0x10);
    assert!(matches!(
        expect(&raw, 0x2000),
        LoadError::SegmentFile { segment: 0, .. }
    ));
}

#[test]
fn corrupt_lz4_is_rejected() {
    let file = nso_file::write_nso(
        [
            Payload {
                mem: 0,
                decoded_len: 0x100,
                file_bytes: vec![0x10],
                compressed: true,
                csize: 1,
            },
            nso_file::raw(0x100, zeros(0xF00), false, false),
            nso_file::raw(0x1000, zeros(0x100), false, false),
        ],
        0,
    );
    assert!(matches!(
        expect(&file, 0x2000),
        LoadError::Lz4 { segment: 0, .. }
    ));
}

#[test]
fn the_image_size_must_match_the_layout() {
    let built = linked::build(&Spec::default());
    assert!(matches!(
        expect(&built.file, 0x3000),
        LoadError::ImageSize {
            image: 0x2000,
            layout: 0x3000,
            ..
        }
    ));
}

#[test]
fn the_data_segment_must_be_page_aligned() {
    let mut spec = Spec::default();
    spec.data_off = 0x1080;
    let built = linked::build(&spec);
    assert!(matches!(
        expect(&built.file, built.size),
        LoadError::DataAlign { .. }
    ));
}

#[test]
fn segments_must_stay_in_order() {
    let file = nso_file::write_nso(
        [
            nso_file::raw(0, zeros(0x40), false, false),
            nso_file::raw(0, zeros(0x10), false, false),
            nso_file::raw(0x1000, zeros(0x10), false, false),
        ],
        0,
    );
    assert!(matches!(
        expect(&file, 0x2000),
        LoadError::SegmentOrder { .. }
    ));
}

#[test]
fn a_module_needs_mod0() {
    let file = nso_file::write_nso(
        [
            nso_file::raw(0, zeros(0x100), false, false),
            nso_file::raw(0x100, zeros(0xF00), false, false),
            nso_file::raw(0x1000, zeros(0x100), false, false),
        ],
        0,
    );
    assert!(matches!(
        expect(&file, 0x2000),
        LoadError::MissingMod0 { .. }
    ));
}

#[test]
fn a_dynamic_section_needs_a_symbol_hash() {
    let mut spec = Spec::default();
    spec.hash = HashKind::Missing;
    let built = linked::build(&spec);
    assert!(matches!(
        expect(&built.file, built.size),
        LoadError::Dynamic { .. }
    ));
}
