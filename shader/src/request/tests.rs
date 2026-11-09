//! Request-contract tests.

use super::*;
use crate::identity;
use crate::types::{
    Answers, CONTROL_BYTES, GEOMETRY_VERSION, GeometryInput, GeometryOutput, HostCaps, SampleClass,
    ScalarType, Stage, SubgroupSizes, TextureAnswer, TextureShape,
};

fn device() -> HostState {
    HostState {
        caps: HostCaps {
            float64: true,
            storage_align: 0,
            subgroup: SubgroupSizes {
                vertex: 32,
                fragment: 32,
                compute: 32,
            },
            gather_bits: 0,
        },
        geometry_subgroup: None,
        matrix_max_shared: 0,
    }
}

fn vs_program() -> (Vec<u8>, Vec<u8>) {
    let mut control = vec![0u8; CONTROL_BYTES];
    control[0x700..0x704].copy_from_slice(&0x40u32.to_le_bytes());
    control[0x704..0x708].copy_from_slice(&0x40u32.to_le_bytes());
    (control, vec![0u8; 0x40])
}

#[test]
fn vertex_request_line_uses_the_provisional_key() {
    let (control, code) = vs_program();
    let answers = Answers::default();
    let id = [0x11u8; 32];
    let (prepared, c1) = prepare(
        Stage::Vertex,
        &control,
        &code,
        &[],
        &answers,
        &device(),
        &id,
        None,
    )
    .unwrap();
    assert!(!prepared.final_key);
    assert!(c1.is_empty());
    assert_eq!(
        identity::hex_encode(prepared.key.as_bytes()),
        "b7b00280eb88ea7cd6726899c78a0631cf01daaf6023ba267aada57066d328c3"
    );
    let hex = identity::hex_encode(prepared.key.as_bytes());
    let line = translation_line(
        &prepared,
        &format!("/cache/{hex}.code"),
        &c1,
        &answers,
        &control,
        "/cache",
        &device(),
    )
    .unwrap();
    assert_eq!(
        line,
        format!(
            "{{\"job\":{{\"key\":\"{hex}\",\"stage\":\"vs\",\"debug\":false,\"code\":\"/cache/{hex}.code\",\"c1\":\"\",\"tex\":{{}},\"img\":{{}},\"attr\":{{}},\"fout\":{{}},\"shared\":0}},\"out\":\"/cache\"}}"
        )
    );
}

#[test]
fn compute_request_carries_root_layout_and_register_banks() {
    let mut control = vec![0u8; CONTROL_BYTES];
    control[0x700..0x704].copy_from_slice(&0x40u32.to_le_bytes());
    control[0x704..0x708].copy_from_slice(&0x40u32.to_le_bytes());
    control[0x748..0x754].copy_from_slice(&{
        let mut bytes = [0u8; 12];
        bytes[..4].copy_from_slice(&4u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        bytes[8..].copy_from_slice(&1u32.to_le_bytes());
        bytes
    });
    control[0x858..0x860].copy_from_slice(b"DKRBANK1");
    control[0x860..0x864].copy_from_slice(b"DKC1");
    control[0x864..0x868].copy_from_slice(&[1, 2, 3, 4]);
    control[0x86c..0x874].copy_from_slice(&[8, 7, 6, 5, 4, 3, 2, 1]);
    let code = vec![0u8; 0x40];
    let answers = Answers::default();
    let (prepared, c1) = prepare(
        Stage::Compute,
        &control,
        &code,
        &[],
        &answers,
        &device(),
        &[0x11; 32],
        None,
    )
    .unwrap();
    let hex = identity::hex_encode(prepared.key.as_bytes());
    let line = translation_line(
        &prepared,
        &format!("/cache/{hex}.code"),
        &c1,
        &answers,
        &control,
        "/cache",
        &device(),
    )
    .unwrap();
    let expected = format!(
        "{{\"job\":{{\"key\":\"{hex}\",\"stage\":\"cs\",\"debug\":false,\"code\":\"/cache/{hex}.code\",\"c1\":\"\",\"native_register_banks\":true,\"storage_candidates_version\":3,\"native_bindless_version\":8,\"tex\":{{}},\"img\":{{}},\"attr\":{{}},\"fout\":{{}},\"shared\":0,\"local\":[4,1,1],\"c0\":[1,2,3,4],\"c0_version\":2,\"c0_roots\":[8,7,6,5,4,3,2,1]}},\"out\":\"/cache\"}}"
    );
    assert_eq!(line, expected);
    assert!(prepared.require_c0);
}

#[test]
fn fragment_samples_and_early_tests_are_named_in_the_request() {
    let (mut control, code) = vs_program();
    control[0x718] = 1;
    let mut answers = Answers::default();
    answers.tex[2] = TextureAnswer {
        shape: Some(TextureShape::Tex2d),
        sample: SampleClass::Sint,
    };
    answers.img_type[1] = 4;
    answers.img_format[1] = 99;
    answers.attr_type[0] = ScalarType::Uint;
    answers.frag_out_type[0] = ScalarType::Sint;
    let (prepared, c1) = prepare(
        Stage::Fragment,
        &control,
        &code,
        &[],
        &answers,
        &device(),
        &[0x11; 32],
        None,
    )
    .unwrap();
    let line = translation_line(
        &prepared,
        "/c/p.code",
        &c1,
        &answers,
        &control,
        "/c",
        &device(),
    )
    .unwrap();
    assert!(line.contains("\"stage\":\"ps\""));
    assert!(line.contains("\"2\":{\"type\":\"2d\",\"fmt\":\"R32Sint\"}"));
    assert!(line.contains("\"1\":{\"type\":\"2d\",\"fmt\":\"R8G8B8A8Unorm\"}"));
    assert!(line.contains("\"attr\":{\"0\":\"uint\"}"));
    assert!(line.contains("\"fout\":{\"0\":\"sint\"}"));
    assert!(line.contains("\"early_fragment_tests\":true"));
}

#[test]
fn ampere_geometry_and_wrong_workaround_never_become_a_request() {
    let (mut control, code) = vs_program();
    control[..4].copy_from_slice(&0x9876_1234u32.to_le_bytes());
    control[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
    assert_eq!(
        prepare(
            Stage::Vertex,
            &control,
            &code,
            &[],
            &Answers::default(),
            &device(),
            &[0; 32],
            None
        )
        .unwrap_err(),
        PrepareError::AmpereNotLowered
    );

    let (control, code) = vs_program();
    let mut answers = Answers::default();
    answers.geometry_input = GeometryInput::Triangles;
    assert_eq!(
        prepare(
            Stage::Vertex,
            &control,
            &code,
            &[],
            &answers,
            &device(),
            &[0; 32],
            None
        )
        .unwrap_err(),
        PrepareError::BadProgram("geometry input on another stage")
    );

    let (mut control, code) = vs_program();
    control[0x858..0x860].copy_from_slice(b"DKRBANK1");
    control[0x874..0x87c].copy_from_slice(b"OOTVIS01");
    control[0x87c..0x880].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        prepare(
            Stage::Fragment,
            &control,
            &code,
            &[],
            &Answers::default(),
            &device(),
            &[0; 32],
            None
        )
        .unwrap_err(),
        PrepareError::BadProgram("oot visual workaround")
    );
}

#[test]
fn geometry_program_hashes_the_versioned_suffix() {
    let mut control = vec![0u8; CONTROL_BYTES];
    let length = 0x90u32;
    control[0x700..0x704].copy_from_slice(&length.to_le_bytes());
    control[0x704..0x708].copy_from_slice(&length.to_le_bytes());
    let mut code = vec![0u8; length as usize];
    code[0x30..0x34].copy_from_slice(&(4u32 << 10).to_le_bytes());
    code[0x38..0x3c].copy_from_slice(&(1u32 << 24).to_le_bytes());
    code[0x3c..0x40].copy_from_slice(&(1u32 << 24).to_le_bytes());
    code[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
    let mut answers = Answers::default();
    answers.geometry_input = GeometryInput::Points;
    let mut host = device();
    host.geometry_subgroup = Some(32);
    let (prepared, _) = prepare(
        Stage::Geometry,
        &control,
        &code,
        &[],
        &answers,
        &host,
        &[0x11; 32],
        None,
    )
    .unwrap();
    assert_eq!(prepared.geometry.unwrap().version, GEOMETRY_VERSION);
    assert_eq!(prepared.geometry.unwrap().input, GeometryInput::Points);
    assert_eq!(prepared.geometry.unwrap().output, GeometryOutput::Points);
    assert_eq!(prepared.geometry.unwrap().invocations, 1);
    assert_eq!(prepared.geometry.unwrap().max_output_vertices, 1);
    let expected = identity::code_hash(
        Stage::Geometry as u32,
        &control,
        &code,
        &[],
        Some((GEOMETRY_VERSION, 1)),
    );
    assert_eq!(prepared.code_hash, expected);

    code[0x30..0x34].copy_from_slice(&((4u32 << 10) | (1 << 24)).to_le_bytes());
    assert_eq!(
        prepare(
            Stage::Geometry,
            &control,
            &code,
            &[],
            &answers,
            &host,
            &[0; 32],
            None
        )
        .unwrap_err(),
        PrepareError::BadProgram("geometry metadata")
    );
    assert_eq!(
        prepare(
            Stage::Geometry,
            &control,
            &code,
            &[],
            &answers,
            &device(),
            &[0; 32],
            None
        )
        .unwrap_err(),
        PrepareError::HostContract
    );
}

#[test]
fn paths_escape_quotes() {
    assert_eq!(json_escape("a\"b\\c"), "a\\\"b\\\\c");
    assert_eq!(json_escape("\n"), "\\u000a");
}
